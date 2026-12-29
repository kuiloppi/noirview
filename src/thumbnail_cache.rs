//! Disposable, bounded thumbnail/embedded-preview cache. PNG blobs are committed
//! atomically in a separate SQLite database; user state and source files are untouched.
use crate::state::others_at_it;
use anyhow::{ensure, Result};
use crossbeam_channel::{bounded, Sender};
use image::{
    codecs::png::{CompressionType, FilterType, PngEncoder},
    DynamicImage, ImageDecoder, ImageEncoder, RgbaImage,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Longer side of a stored proxy.
pub const PROXY_SIDE: u32 = 2560;
const VERSION: u8 = 1;
const MAX_BLOB: usize = 6 * 1024 * 1024;
// Opaque thumbnails are stored as JPEG (~10-40 KiB by their size), so the
// byte budget, not the entry count, decides how many fit: the count is only
// a backstop, at least this many and one per `ENTRY_FLOOR` bytes of budget.
const MAX_ENTRIES: u64 = 65536;
/// The smallest entry the count backstop allows for (a 256 px thumbnail is
/// about 9 KiB): it must never stop a budget from filling with bytes.
const ENTRY_FLOOR: u64 = 4 * 1024;
/// A budget with no practical limit (MiB); only free disk space stops writes.
pub const UNLIMITED_MB: usize = 1 << 28;
/// How often free disk space is checked again.
const SPACE_CHECK: Duration = Duration::from_secs(10);
const JPEG_QUALITY: u8 = 90;
const PENDING_BYTES: usize = 64 * 1024 * 1024;
const PENDING_ENTRIES: usize = 128;
const DATABASE: &str = "cache-v1.sqlite3";
/// The longest a cache left by a run that did not end in order is checked
/// for damage (it reads the whole file).
const DAMAGE_CHECK: Duration = Duration::from_secs(10);
/// Tries of a read held off by a lock (10, 20, 30, 40 ms apart, plus the
/// connection's own 20 ms each).
const READ_TRIES: u32 = 5;

#[derive(Clone, Copy)]
pub enum Kind {
    Thumbnail,
    Preview,
    /// Screen-sized first view of a large image (Aggressive loading).
    Proxy,
}
impl Kind {
    fn cap(self) -> u32 {
        match self {
            Self::Thumbnail => 512,
            Self::Preview => 1024,
            Self::Proxy => PROXY_SIDE,
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    size: u64,
    seconds: u64,
    nanos: u32,
    identity: Vec<u8>,
}
impl Stamp {
    fn read(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        let mut identity = Vec::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            identity.extend(meta.dev().to_le_bytes());
            identity.extend(meta.ino().to_le_bytes());
            identity.extend(meta.ctime().to_le_bytes());
            identity.extend(meta.ctime_nsec().to_le_bytes());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            identity.extend(meta.creation_time().to_le_bytes());
        }
        Some(Self {
            size: meta.len(),
            seconds: modified.as_secs(),
            nanos: modified.subsec_nanos(),
            identity,
        })
    }
}
pub struct Token {
    source: PathBuf,
    stamp: Stamp,
    key: Vec<u8>,
    epoch: u64,
    kind: Kind,
    /// The key is for colour-managed pixels.
    colour: bool,
}
impl Token {
    /// Whether the entry's pixels are colour-managed: they are to be made
    /// that way too (the setting may have changed meanwhile).
    pub fn colour(&self) -> bool {
        self.colour
    }
}
/// An entry to keep for its image's new state: rewritten with the same
/// pixels (keywords written), or moved to another folder.
struct Rekey {
    old: Vec<u8>,
    new: Vec<u8>,
    /// Moved: the image's new name (`source_name`) and share.
    place: Option<(String, String)>,
}
pub struct Stats {
    pub hits: u64,
    pub writes: u64,
    pub bytes: u64,
    pub entries: u64,
    pub pending: usize,
    pub skipped: u64,
    pub errors: u64,
    /// The newest write error's text (for Settings).
    pub last_error: Option<String>,
}
/// A watched folder's own share of a cache: browsing other folders never
/// removes its entries, and without `remove_oldest` nothing is removed from
/// it at all (new entries wait for room and NoirView asks).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pool {
    /// Stored with its entries (`pool_name`).
    pub name: String,
    pub root: PathBuf,
    pub subfolders: bool,
    /// Bytes.
    pub budget: usize,
    pub remove_oldest: bool,
}
impl Pool {
    pub fn new(root: &Path, subfolders: bool, budget_mb: usize, remove_oldest: bool) -> Self {
        Self {
            name: pool_name(root),
            root: root.to_path_buf(),
            subfolders,
            budget: budget_bytes(budget_mb),
            remove_oldest,
        }
    }
    fn covers(&self, path: &Path) -> bool {
        use crate::model::path_under;
        if self.subfolders {
            path_under(path, &self.root)
        } else {
            path.parent()
                .is_some_and(|p| path_under(p, &self.root) && path_under(&self.root, p))
        }
    }
}
/// A folder's path as stored with its cache entries (case-insensitive on
/// Windows).
pub fn pool_name(path: &Path) -> String {
    if cfg!(windows) {
        let text = crate::model::shown_path(path).replace('/', "\\");
        text.trim_end_matches('\\').to_lowercase()
    } else {
        path.to_string_lossy().trim_end_matches('/').to_string()
    }
}
/// A watched folder's share at its limit, or the disk low on space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    /// The watched folder (`None`: the disk).
    pub folder: Option<PathBuf>,
    pub percent: u32,
    pub budget: u64,
}
/// The disk's entry in `Core::alerted`.
const DISK_ALERT: &str = "\0disk";
struct Core {
    root: Option<PathBuf>,
    /// Pixels are colour-managed (`colour.rs`): part of every key, so a
    /// change of the setting makes the images again.
    colour: AtomicBool,
    wake: Arc<dyn Fn() + Send + Sync>,
    reader: Mutex<Option<Connection>>,
    budget: AtomicUsize,
    epoch: AtomicU64,
    hits: AtomicU64,
    writes: AtomicU64,
    bytes: AtomicU64,
    entries: AtomicU64,
    needs_prune: AtomicBool,
    pending: Mutex<PendingWrites>,
    active: AtomicBool,
    accepting: AtomicBool,
    skipped: AtomicU64,
    errors: AtomicU64,
    last_error: Mutex<Option<String>>,
    /// The file was checked for damage this session (once, when first opened).
    checked: AtomicBool,
    /// Writes stop while the cache's disk has less free space than this.
    keep_free: AtomicU64,
    space: Mutex<Option<(Instant, Option<u64>)>>,
    /// Watched folders' shares; their bytes and entries by pool name ('' for
    /// all other folders), known once the writer has opened the database.
    pools: Mutex<Vec<Pool>>,
    pools_changed: AtomicBool,
    usage: Mutex<HashMap<String, (u64, u64)>>,
    /// Entries already moved into their folder's share this session, and
    /// those waiting for the writer (key, share).
    claimed: Mutex<HashSet<Vec<u8>>>,
    #[allow(clippy::type_complexity)]
    claims: Mutex<Vec<(Vec<u8>, String, String, u32)>>,
    /// Sources whose entries are to go (images removed).
    forgets: Mutex<Vec<String>>,
    /// Entries whose image was rewritten with the same pixels or moved.
    rekeys: Mutex<Vec<Rekey>>,
    /// Shares whose entries of unknown image are to go (after a full check
    /// gave every existing image's entries their image).
    unknowns: Mutex<Vec<String>>,
    /// Shares at least this full (%) are told about once (0: never).
    alert_percent: AtomicU64,
    alerted: Mutex<HashSet<String>>,
    alerts: Mutex<Vec<Alert>>,
    /// New entries not stored because their share was full.
    refused: AtomicU64,
    /// New entries that were to be stored but were not (an error, no disk
    /// space, pushed out of a full queue).
    lost: AtomicU64,
    /// Shares that refused an entry (until their budget grows or something
    /// leaves them).
    refusing: Mutex<HashSet<String>>,
    /// Thumbnails being made again at another size (`remake`).
    remake: Mutex<Option<RemakeJob>>,
}
/// Thumbnails made again at another size (Settings): how far the run is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Remake {
    pub side: u32,
    /// Only the images of this (`remake_images`: what the caller named
    /// them), not the whole cache.
    pub only: Option<String>,
    /// Entries looked at, of about `total` (all entries when it began), or
    /// with `only` images, of all of them.
    pub examined: u64,
    pub total: u64,
    /// Made smaller from their stored copy (no image file read).
    pub shrunk: u64,
    /// Removed, to be made again from their image (they were smaller).
    pub removed: u64,
    /// Bytes of the entries changed, before and after.
    pub bytes_before: u64,
    pub bytes_after: u64,
    /// Stored copies that could not be read (removed: made again later).
    pub failed: u64,
    pub finished: bool,
    pub stopped: bool,
    pub error: Option<String>,
}
struct RemakeJob {
    progress: Remake,
    /// The last entry looked at (key order).
    cursor: Vec<u8>,
    /// With `only`: the images' names as stored, looked at from `next`.
    images: Vec<String>,
    next: usize,
    epoch: u64,
    stop: bool,
}
/// The entries one turn of the remake looks at.
enum RemakeBatch {
    /// The next ones in key order after this key.
    After(Vec<u8>),
    /// Those of these images.
    Images(Vec<String>),
}
/// Entries the remake looks at in one turn of the writer.
const REMAKE_BATCH: usize = 64;
/// What one turn of the remake did.
#[derive(Default)]
struct RemakeTurn {
    examined: u64,
    last: Vec<u8>,
    shrunk: u64,
    removed: u64,
    failed: u64,
    bytes_before: u64,
    bytes_after: u64,
}
impl Core {
    /// Free space on the cache's disk (checked at most every `SPACE_CHECK`).
    fn free_space(&self) -> Option<u64> {
        let root = self.root.as_deref()?;
        let mut space = self.space.lock().unwrap();
        if let Some((at, free)) = *space {
            if at.elapsed() < SPACE_CHECK {
                return free;
            }
        }
        let free = crate::disk::free_space(root);
        *space = Some((Instant::now(), free));
        free
    }
    fn space_ok(&self) -> bool {
        let keep = self.keep_free.load(Ordering::Relaxed);
        keep == 0 || self.free_space().is_none_or(|free| free >= keep)
    }
    /// The most specific watched folder's share that holds `path`.
    fn pool_of(&self, path: &Path) -> Option<Pool> {
        self.pools
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.covers(path))
            .max_by_key(|p| p.root.as_os_str().len())
            .cloned()
    }
    fn usage_of(&self, name: &str) -> (u64, u64) {
        self.usage
            .lock()
            .unwrap()
            .get(name)
            .copied()
            .unwrap_or_default()
    }
    /// Tells once when a share without `remove_oldest` passes the alert level
    /// (again only after it went 5 points below it).
    fn check_alert(&self, pool: &Pool, bytes: u64) {
        let level = self.alert_percent.load(Ordering::Relaxed);
        if level == 0 || pool.remove_oldest || pool.budget == 0 {
            return;
        }
        let percent = (bytes.saturating_mul(100) / pool.budget as u64).min(999);
        let mut alerted = self.alerted.lock().unwrap();
        if percent >= level {
            if alerted.insert(pool.name.clone()) {
                self.alerts.lock().unwrap().push(Alert {
                    folder: Some(pool.root.clone()),
                    percent: percent as u32,
                    budget: pool.budget as u64,
                });
                (self.wake)();
            }
        } else if percent + 5 < level {
            alerted.remove(&pool.name);
        }
    }
    fn check_disk(&self, ok: bool) {
        let mut alerted = self.alerted.lock().unwrap();
        if ok {
            alerted.remove(DISK_ALERT);
        } else if alerted.insert(DISK_ALERT.into()) {
            self.alerts.lock().unwrap().push(Alert {
                folder: None,
                percent: 100,
                budget: self.keep_free.load(Ordering::Relaxed),
            });
            (self.wake)();
        }
    }
}
fn budget_bytes(mb: usize) -> usize {
    mb.saturating_mul(1024 * 1024)
}
/// Pixels still to be encoded by the writer, or an image its producer
/// already encoded (large first views: ~1 MiB instead of ~15 MiB waiting).
enum Payload {
    Pixels(RgbaImage),
    Encoded { blob: Vec<u8>, size: [u32; 2] },
}
impl Payload {
    fn bytes(&self) -> usize {
        match self {
            Self::Pixels(pixels) => pixels.as_raw().len(),
            Self::Encoded { blob, .. } => blob.len(),
        }
    }
}
/// Entries the writer stores in one transaction at most.
const BATCH: usize = 64;
/// A pending write checked and encoded, ready for the database.
struct Ready {
    key: Vec<u8>,
    source: PathBuf,
    /// `source_name` and the kind's size: the entry's image, for removing
    /// earlier versions and removed images.
    source_name: String,
    kind: u32,
    epoch: u64,
    blob: Vec<u8>,
    dimensions: [u32; 2],
    /// The stored image's longer side (px).
    side: u32,
}
struct PendingWrite {
    token: Token,
    pixels: Payload,
    dimensions: [u32; 2],
}
#[derive(Default)]
struct PendingWrites {
    jobs: VecDeque<PendingWrite>,
    bytes: usize,
    /// Taken by the writer and not in the database yet (epoch, key).
    writing: Vec<(u64, Vec<u8>)>,
}
impl PendingWrites {
    fn remove(&mut self, index: usize) -> PendingWrite {
        let job = self.jobs.remove(index).unwrap();
        self.bytes -= job.pixels.bytes();
        job
    }
    fn insert(&mut self, job: PendingWrite) -> u64 {
        if let Some(i) = self.jobs.iter().position(|j| j.token.key == job.token.key) {
            self.remove(i);
        }
        let bytes = job.pixels.bytes();
        let mut skipped = 0;
        // Keep the latest demand during extreme fast paging. A complete maximum
        // grid page (64 x 512² RGBA) fits; control-channel pressure never drops it.
        while !self.jobs.is_empty()
            && (self.jobs.len() >= PENDING_ENTRIES || self.bytes + bytes > PENDING_BYTES)
        {
            self.remove(0);
            skipped += 1;
        }
        if bytes > PENDING_BYTES {
            return skipped + 1;
        }
        self.bytes += bytes;
        self.jobs.push_back(job);
        skipped
    }
}
enum Command {
    Wake,
    Prune,
    Touch(Vec<u8>),
    Clear(Sender<Result<(), String>>),
    Flush(Sender<()>),
    #[cfg(test)]
    Pause(Sender<()>, crossbeam_channel::Receiver<()>),
}
pub struct ThumbnailCache {
    core: Arc<Core>,
    tx: Option<Sender<Command>>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl ThumbnailCache {
    pub fn new(root: Option<PathBuf>, budget_mb: usize) -> Self {
        Self::with_wake(root, budget_mb, || {})
    }
    pub fn with_wake(
        root: Option<PathBuf>,
        budget_mb: usize,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let core = Arc::new(Core {
            root,
            colour: AtomicBool::new(true),
            wake: Arc::new(wake),
            reader: Mutex::new(None),
            budget: AtomicUsize::new(budget_bytes(budget_mb)),
            epoch: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            entries: AtomicU64::new(0),
            needs_prune: AtomicBool::new(false),
            pending: Mutex::new(PendingWrites::default()),
            active: AtomicBool::new(false),
            accepting: AtomicBool::new(true),
            skipped: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            last_error: Mutex::new(None),
            checked: AtomicBool::new(false),
            keep_free: AtomicU64::new(0),
            space: Mutex::new(None),
            pools: Mutex::new(Vec::new()),
            pools_changed: AtomicBool::new(false),
            usage: Mutex::new(HashMap::new()),
            claimed: Mutex::new(HashSet::new()),
            claims: Mutex::new(Vec::new()),
            forgets: Mutex::new(Vec::new()),
            unknowns: Mutex::new(Vec::new()),
            rekeys: Mutex::new(Vec::new()),
            alert_percent: AtomicU64::new(0),
            alerted: Mutex::new(HashSet::new()),
            alerts: Mutex::new(Vec::new()),
            refused: AtomicU64::new(0),
            lost: AtomicU64::new(0),
            refusing: Mutex::new(HashSet::new()),
            remake: Mutex::new(None),
        });
        let mut worker_handle = None;
        let tx = if core.root.is_some() {
            // Small control channel; pixel writes remain in the bounded retry buffer.
            let (tx, rx) = bounded(2);
            let worker = core.clone();
            worker_handle = Some(std::thread::spawn(move || {
                let mut connection = None;
                let mut flushes = Vec::new();
                // What is stored is counted from the start (Settings shows
                // it and asks about thumbnails made at another size), not
                // only after the first write; read only, so reads made
                // meanwhile are not held up.
                worker.count_stored();
                loop {
                    let command = match rx.try_recv() {
                        Ok(command) => Some(command),
                        Err(_)
                            if !worker.pending.lock().unwrap().jobs.is_empty()
                                || !worker.claims.lock().unwrap().is_empty()
                                || !worker.forgets.lock().unwrap().is_empty()
                                || !worker.unknowns.lock().unwrap().is_empty()
                                || !worker.rekeys.lock().unwrap().is_empty()
                                || worker.remaking() =>
                        {
                            None
                        }
                        Err(_) => match rx.recv() {
                            Ok(command) => Some(command),
                            Err(_) => break,
                        },
                    };
                    match command {
                        Some(Command::Wake) | None => {}
                        Some(Command::Prune) => {}
                        Some(Command::Touch(key)) => {
                            if let Ok(c) = worker.writer(&mut connection) {
                                let used = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_micros()
                                    .min(i64::MAX as u128)
                                    as i64;
                                let _ = c.execute(
                                    "UPDATE thumbnails SET used=MAX(?1,COALESCE((SELECT MAX(used) FROM thumbnails),0)+1) WHERE key=?2",
                                    params![used, key],
                                );
                            }
                        }
                        Some(Command::Clear(reply)) => {
                            connection = None;
                            *worker.reader.lock().unwrap() = None;
                            let result = worker.remove_database().map_err(|e| format!("{e:#}"));
                            let _ = reply.send(result);
                        }
                        Some(Command::Flush(reply)) => flushes.push(reply),
                        #[cfg(test)]
                        Some(Command::Pause(entered, release)) => {
                            let _ = entered.send(());
                            let _ = release.recv_timeout(Duration::from_secs(10));
                        }
                    }
                    // Entries moving into their watched folder's share, in one go.
                    let claims = std::mem::take(&mut *worker.claims.lock().unwrap());
                    if !claims.is_empty() {
                        if let Err(error) = worker.claim_all(&mut connection, &claims) {
                            if others_at_it(&error) {
                                // Tried again on the next turn.
                                worker.claims.lock().unwrap().extend(claims);
                            } else {
                                let mut claimed = worker.claimed.lock().unwrap();
                                for (key, ..) in &claims {
                                    claimed.remove(key);
                                }
                            }
                        }
                    }
                    // Entries of images rewritten with the same pixels.
                    let rekeys = std::mem::take(&mut *worker.rekeys.lock().unwrap());
                    if !rekeys.is_empty() {
                        if let Err(error) = worker.rekey_all(&mut connection, &rekeys) {
                            if others_at_it(&error) {
                                worker.rekeys.lock().unwrap().extend(rekeys);
                            }
                        }
                    }
                    // Entries of removed images.
                    let forgets = std::mem::take(&mut *worker.forgets.lock().unwrap());
                    let unknowns = std::mem::take(&mut *worker.unknowns.lock().unwrap());
                    if !forgets.is_empty() || !unknowns.is_empty() {
                        if let Err(error) = worker.forget_all(&mut connection, &forgets, &unknowns)
                        {
                            if others_at_it(&error) {
                                worker.forgets.lock().unwrap().extend(forgets);
                                worker.unknowns.lock().unwrap().extend(unknowns);
                            }
                        }
                    }
                    // Everything pending now, in one transaction (a hard disk
                    // writes a group about as fast as one).
                    let jobs: Vec<PendingWrite> = {
                        let mut pending = worker.pending.lock().unwrap();
                        let count = pending.jobs.len().min(BATCH);
                        if count > 0 {
                            worker.active.store(true, Ordering::Relaxed);
                        }
                        let jobs: Vec<_> = (0..count).map(|_| pending.remove(0)).collect();
                        pending.writing = jobs
                            .iter()
                            .map(|job| (job.token.epoch, job.token.key.clone()))
                            .collect();
                        jobs
                    };
                    if !jobs.is_empty() {
                        let ready: Vec<Ready> = jobs
                            .iter()
                            .filter_map(|job| match worker.prepare(job) {
                                Ok(ready) => ready,
                                Err(error) => {
                                    worker.failed(1, &error);
                                    if std::env::var_os("NOIRVIEW_IMAGE_TRACE").is_some() {
                                        eprintln!("thumbnail cache write failed: {error:#}");
                                    }
                                    None
                                }
                            })
                            .collect();
                        if !ready.is_empty() {
                            for attempt in 0..7 {
                                match worker.store_batch(&mut connection, &ready) {
                                    Ok(()) => break,
                                    // (Another window writes its own there.)
                                    Err(error) if attempt < 6 && others_at_it(&error) => {
                                        std::thread::sleep(Duration::from_millis(20 << attempt));
                                    }
                                    // A damaged cache file (a crash, a disk
                                    // fault) is of no use: it is started anew
                                    // and the entries are stored again.
                                    Err(error) if attempt < 3 && damaged(&error) => {
                                        connection = None;
                                        *worker.reader.lock().unwrap() = None;
                                        let renewed = worker.remove_database();
                                        *worker.last_error.lock().unwrap() = Some(match renewed {
                                            Ok(()) => format!(
                                                "the cache file was damaged and has been started anew ({error:#})"
                                            ),
                                            Err(e) => format!(
                                                "the cache file is damaged ({error:#}) and could not be removed: {e:#}"
                                            ),
                                        });
                                    }
                                    Err(error) => {
                                        worker.failed(ready.len() as u64, &error);
                                        if std::env::var_os("NOIRVIEW_IMAGE_TRACE").is_some() {
                                            eprintln!("thumbnail cache write failed: {error:#}");
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                        worker.pending.lock().unwrap().writing.clear();
                        worker.active.store(false, Ordering::Relaxed);
                    }
                    if worker.pending.lock().unwrap().jobs.is_empty() {
                        // Closing: the log goes into the database, so an
                        // empty one tells the next start that all is well.
                        if !flushes.is_empty() && !worker.accepting.load(Ordering::Relaxed) {
                            if let Some(c) = &connection {
                                let _ = c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                            }
                        }
                        for reply in flushes.drain(..) {
                            let _ = reply.send(());
                        }
                    }
                    if worker.needs_prune.swap(false, Ordering::Relaxed) {
                        let _ = worker.prune(&mut connection);
                    }
                    // Thumbnails at another size, a little at a time and
                    // only while nothing new waits to be stored.
                    if worker.remaking() && worker.pending.lock().unwrap().jobs.is_empty() {
                        worker.remake_step(&mut connection);
                    }
                    (worker.wake)();
                }
            }));
            Some(tx)
        } else {
            None
        };
        Self {
            core,
            tx,
            worker: worker_handle,
        }
    }
    /// Whether the images are colour-managed (Settings `colour_manage`).
    pub fn set_colour_managed(&self, on: bool) {
        self.core.colour.store(on, Ordering::Relaxed);
    }
    pub fn configure(&self, mb: usize) {
        let bytes = budget_bytes(mb);
        let old = self.core.budget.swap(bytes, Ordering::Relaxed);
        if bytes > 0 && bytes < old {
            self.core.needs_prune.store(true, Ordering::Relaxed);
            if let Some(tx) = &self.tx {
                let _ = tx.try_send(Command::Prune);
            }
        }
    }
    /// Sets the byte budget directly (a full cache without filling it).
    #[cfg(test)]
    pub fn core_budget_for_test(&self, bytes: usize) {
        self.core.budget.store(bytes, Ordering::Relaxed);
    }
    /// Byte budget (0 when disabled).
    pub fn budget(&self) -> u64 {
        self.core.budget.load(Ordering::Relaxed) as u64
    }
    /// Stop writing while the cache's disk has less free space than `bytes`
    /// (0: no check).
    pub fn keep_free(&self, bytes: u64) {
        self.core.keep_free.store(bytes, Ordering::Relaxed);
    }
    /// The folder of the cache's files.
    pub fn root(&self) -> Option<&Path> {
        self.core.root.as_deref()
    }
    /// Free space on the cache's disk, if known.
    pub fn free_space(&self) -> Option<u64> {
        self.core.free_space()
    }
    /// Whether the cache's disk has the free space it must keep.
    pub fn space_ok(&self) -> bool {
        self.core.space_ok()
    }
    /// Room for a background pass among the other folders: below 90 % of
    /// the budget, so it never evicts its own earlier entries, and enough
    /// free disk space.
    pub fn has_room(&self) -> bool {
        let budget = self.budget();
        budget > 0 && self.general_usage().0 < budget / 10 * 9 && self.space_ok()
    }
    /// `has_room` for the image at `path`: in a watched folder its own share
    /// (full only when it removes nothing).
    pub fn has_room_for(&self, path: &Path) -> bool {
        match self.core.pool_of(path) {
            Some(pool) => {
                self.budget() > 0
                    && self.space_ok()
                    && (pool.remove_oldest
                        || (self.core.usage_of(&pool.name).0 < pool.budget as u64
                            && !self.core.refusing.lock().unwrap().contains(&pool.name)))
            }
            None => self.has_room(),
        }
    }
    /// `has_room_for` the image's entry of `token`, or an entry of an
    /// earlier version of the image gives its place (edited in a full share).
    pub fn has_room_for_token(&self, token: &Token) -> bool {
        self.has_room_for(&token.source)
            || (self.budget() > 0
                && self.space_ok()
                && self
                    .core
                    .read_with(|c| {
                        c.query_row(
                            "SELECT 1 FROM thumbnails WHERE source=?1 AND kind=?2 AND key<>?3",
                            params![source_name(&token.source), token.kind.cap(), token.key],
                            |_| Ok(()),
                        )
                        .optional()
                    })
                    .is_some())
    }
    /// Whether a watched folder's share that was short of room has some
    /// again: below 90 % of it (its limit raised, images removed).
    pub fn has_room_again(&self, root: &Path) -> bool {
        let name = pool_name(root);
        let pool = self
            .core
            .pools
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.name == name)
            .cloned();
        self.budget() > 0
            && self.space_ok()
            && pool.is_none_or(|p| {
                p.remove_oldest
                    || (self.core.usage_of(&name).0 < (p.budget / 10 * 9) as u64
                        && !self.core.refusing.lock().unwrap().contains(&name))
            })
    }
    /// The cache file's own number, another after the cache was emptied or
    /// started anew; 0 when there is no file yet, `None` when it cannot be
    /// read now.
    pub fn id(&self) -> Option<i64> {
        if !self.stored() {
            return Some(0);
        }
        self.core.read_with(|c| {
            c.pragma_query_value(None, "application_id", |r| r.get(0))
                .map(Some)
        })
    }
    /// The watched folders' shares (replaces the earlier list).
    pub fn set_pools(&self, pools: Vec<Pool>) {
        let mut current = self.core.pools.lock().unwrap();
        if *current == pools {
            return;
        }
        let moved = current.len() != pools.len()
            || current
                .iter()
                .zip(&pools)
                .any(|(a, b)| a.name != b.name || a.subfolders != b.subfolders);
        *current = pools;
        drop(current);
        if moved {
            self.core.claimed.lock().unwrap().clear();
        }
        self.core.pools_changed.store(true, Ordering::Relaxed);
        self.core.needs_prune.store(true, Ordering::Relaxed);
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(Command::Prune);
        }
    }
    /// Shares at least this full (%) are told about once (0: never).
    pub fn set_alert_percent(&self, percent: u32) {
        self.core
            .alert_percent
            .store(u64::from(percent), Ordering::Relaxed);
    }
    pub fn take_alerts(&self) -> Vec<Alert> {
        std::mem::take(&mut *self.core.alerts.lock().unwrap())
    }
    /// Bytes and entries in a watched folder's share.
    pub fn pool_usage(&self, root: &Path) -> (u64, u64) {
        self.core.usage_of(&pool_name(root))
    }
    /// Bytes and entries of all other folders (the whole cache until the
    /// shares are known).
    pub fn general_usage(&self) -> (u64, u64) {
        let usage = self.core.usage.lock().unwrap();
        match usage.get("") {
            Some(u) => *u,
            None if usage.is_empty() => {
                let s = self.stats();
                (s.bytes, s.entries)
            }
            None => (0, 0),
        }
    }
    /// New entries not stored because their watched folder's share was full.
    pub fn refused(&self) -> u64 {
        self.core.refused.load(Ordering::Relaxed)
    }
    /// New entries that could not be stored for another reason.
    pub fn lost(&self) -> u64 {
        self.core.lost.load(Ordering::Relaxed)
    }
    /// Moves an existing entry into its watched folder's share (once a
    /// session per entry).
    pub fn claim(&self, token: &Token) {
        let (Some(tx), Some(pool)) = (&self.tx, self.core.pool_of(&token.source)) else {
            return;
        };
        if !self.core.claimed.lock().unwrap().insert(token.key.clone()) {
            return;
        }
        // Queued for the writer (never dropped); a full control channel
        // already wakes it.
        self.core.claims.lock().unwrap().push((
            token.key.clone(),
            pool.name,
            source_name(&token.source),
            token.kind.cap(),
        ));
        let _ = tx.try_send(Command::Wake);
    }
    /// The entries of `path` before its file is rewritten with the same
    /// pixels (keywords written); `after_rewrite` keeps them for the new file.
    pub fn before_rewrite(&self, path: &Path) -> Vec<Token> {
        // Also of a cache not in use now (first views off): its entries are
        // current again once it is.
        if !self.stored() {
            return Vec::new();
        }
        [Kind::Thumbnail, Kind::Preview, Kind::Proxy]
            .into_iter()
            .filter_map(|kind| self.any_token(path, kind))
            .collect()
    }
    /// The entries made before a rewrite stay current for the file as it is
    /// now, so its thumbnails and first views are not made again.
    pub fn after_rewrite(&self, before: Vec<Token>) {
        self.rekey(
            before
                .into_iter()
                .filter_map(|old| {
                    let new = self.any_token(&old.source, old.kind)?;
                    (new.key != old.key).then_some(Rekey {
                        old: old.key,
                        new: new.key,
                        place: None,
                    })
                })
                .collect(),
        );
    }
    /// The image was copied to `to` and is about to leave `from` (a move):
    /// its entries go with it, so nothing is made again.
    pub fn follow_move(&self, from: &Path, to: &Path) {
        if !self.stored() {
            return;
        }
        let share = self.core.pool_of(to).map_or(String::new(), |p| p.name);
        self.rekey(
            [Kind::Thumbnail, Kind::Preview, Kind::Proxy]
                .into_iter()
                .filter_map(|kind| {
                    Some(Rekey {
                        old: self.any_token(from, kind)?.key,
                        new: self.any_token(to, kind)?.key,
                        place: Some((source_name(to), share.clone())),
                    })
                })
                .collect(),
        );
    }
    /// Whether the cache has a file (written to before).
    fn stored(&self) -> bool {
        self.core
            .root
            .as_ref()
            .is_some_and(|root| root.join(DATABASE).exists())
    }
    fn rekey(&self, moves: Vec<Rekey>) {
        let Some(tx) = &self.tx else {
            return;
        };
        if moves.is_empty() {
            return;
        }
        self.core.rekeys.lock().unwrap().extend(moves);
        let _ = tx.try_send(Command::Wake);
    }
    /// Drops every entry made from `path` (the image was removed).
    pub fn forget(&self, path: &Path) {
        let Some(tx) = &self.tx else {
            return;
        };
        self.core.forgets.lock().unwrap().push(source_name(path));
        let _ = tx.try_send(Command::Wake);
    }
    /// Drops the entries of a watched folder's share whose image is gone
    /// (removed while nothing watched), and with `unknown` those whose image
    /// is not known: called after a full check, which gave every existing
    /// image's entries their image, they belong to images removed before.
    /// Files are checked on the caller's thread; only the removals go to the
    /// writer.
    pub fn sweep(&self, root: &Path, unknown: bool) {
        // A drive that is not there (or whose empty mount point is) says
        // nothing about its images.
        let there = || fs::read_dir(root).is_ok_and(|mut entries| entries.next().is_some());
        if !there() {
            return;
        }
        let name = pool_name(root);
        if unknown {
            // Earlier `claim`s first, so their entries know their image.
            let _ = self.wait_idle(Duration::from_secs(30));
            if let Some(tx) = &self.tx {
                self.core.unknowns.lock().unwrap().push(name.clone());
                let _ = tx.try_send(Command::Wake);
            }
        }
        let sources: Vec<String> = self
            .core
            .read_with(|c| {
                let mut statement = c.prepare(
                    "SELECT DISTINCT source FROM thumbnails WHERE pool=?1 AND source<>''",
                )?;
                let rows = statement.query_map(params![name], |r| r.get::<_, String>(0))?;
                Ok(Some(rows.filter_map(|r| r.ok()).collect()))
            })
            .unwrap_or_default();
        let gone: Vec<String> = sources
            .into_iter()
            .filter(|source| {
                fs::metadata(source).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            })
            .collect();
        // Still there after looking: the images are really gone.
        if !gone.is_empty() && there() {
            for source in gone {
                self.forget(Path::new(&source));
            }
        }
    }
    /// The source image's size stored with a current entry, without decoding it.
    pub fn source_size(&self, token: &Token) -> Option<[u32; 2]> {
        if token.epoch != self.core.epoch.load(Ordering::Relaxed)
            || self.core.budget.load(Ordering::Relaxed) == 0
        {
            return None;
        }
        self.core.read_with(|c| {
            c.query_row(
                "SELECT source_width, source_height FROM thumbnails WHERE key=?1",
                params![token.key],
                |r| Ok([r.get::<_, u32>(0)?, r.get::<_, u32>(1)?]),
            )
            .optional()
        })
    }
    /// Whether a current entry exists, without decoding it.
    pub fn contains(&self, token: &Token) -> bool {
        token.epoch == self.core.epoch.load(Ordering::Relaxed)
            && self.core.budget.load(Ordering::Relaxed) > 0
            && self.core.contains(token)
    }
    /// Whether the entry exists or is on its way to the disk: made already,
    /// by whichever worker.
    pub fn made(&self, token: &Token) -> bool {
        // The queue first: what leaves it is in the database by then.
        let queued = token.epoch == self.core.epoch.load(Ordering::Relaxed) && {
            let pending = self.core.pending.lock().unwrap();
            let same = |epoch: u64, key: &[u8]| epoch == token.epoch && key == token.key;
            pending
                .jobs
                .iter()
                .any(|job| same(job.token.epoch, &job.token.key))
                || pending.writing.iter().any(|(epoch, key)| same(*epoch, key))
        };
        queued || self.contains(token)
    }
    pub fn stats(&self) -> Stats {
        Stats {
            hits: self.core.hits.load(Ordering::Relaxed),
            writes: self.core.writes.load(Ordering::Relaxed),
            bytes: self.core.bytes.load(Ordering::Relaxed),
            entries: self.core.entries.load(Ordering::Relaxed),
            pending: self.core.pending.lock().unwrap().jobs.len()
                + usize::from(self.core.active.load(Ordering::Relaxed)),
            skipped: self.core.skipped.load(Ordering::Relaxed),
            errors: self.core.errors.load(Ordering::Relaxed),
            last_error: self.core.last_error.lock().unwrap().clone(),
        }
    }
    pub fn token(&self, source: &Path, kind: Kind) -> Option<Token> {
        if self.core.root.is_none() || self.core.budget.load(Ordering::Relaxed) == 0 {
            return None;
        }
        self.any_token(source, kind)
    }
    /// `token` for pixels made with `colour` managed or not: none while the
    /// cache is for the other kind (the setting just changed).
    pub fn token_for(&self, source: &Path, kind: Kind, colour: bool) -> Option<Token> {
        self.token(source, kind)
            .filter(|token| token.colour == colour)
    }
    /// `token` also when the cache is not in use.
    fn any_token(&self, source: &Path, kind: Kind) -> Option<Token> {
        let stamp = Stamp::read(source)?;
        let colour = self.core.colour.load(Ordering::Relaxed);
        let mut hash = Sha256::new();
        hash.update(b"NoirView thumbnail pixels");
        hash.update([VERSION]);
        if colour {
            hash.update(b"embedded colour profiles to sRGB");
        }
        hash.update(kind.cap().to_le_bytes());
        let path_bytes = source.as_os_str().as_encoded_bytes();
        hash.update((path_bytes.len() as u64).to_le_bytes());
        hash.update(path_bytes);
        hash.update(stamp.size.to_le_bytes());
        hash.update(stamp.seconds.to_le_bytes());
        hash.update(stamp.nanos.to_le_bytes());
        hash.update(&stamp.identity);
        Some(Token {
            source: source.into(),
            stamp,
            key: hash.finalize().to_vec(),
            epoch: self.core.epoch.load(Ordering::Relaxed),
            kind,
            colour,
        })
    }
    pub fn load(
        &self,
        token: &Token,
        reserve: impl FnOnce(usize) -> bool,
    ) -> Result<Option<(RgbaImage, [u32; 2])>> {
        if token.epoch != self.core.epoch.load(Ordering::Relaxed)
            || self.core.budget.load(Ordering::Relaxed) == 0
        {
            return Ok(None);
        }
        let row = self.core.read(token);
        let Some((png, dimensions)) = row else {
            return Ok(None);
        };
        let decoded = crate::failures::guarded(|| -> Result<_> {
            // JPEG for opaque thumbnails, PNG for alpha and for older entries.
            let format = if png.starts_with(&[0xFF, 0xD8, 0xFF]) {
                image::ImageFormat::Jpeg
            } else {
                image::ImageFormat::Png
            };
            let mut reader = image::ImageReader::with_format(Cursor::new(png), format);
            let mut limits = image::Limits::default();
            // Decoded pixels plus the decoder's working rows.
            let side = token.kind.cap() as u64;
            limits.max_alloc = Some((side * side * 8).max(8 * 1024 * 1024));
            limits.max_image_width = Some(token.kind.cap());
            limits.max_image_height = Some(token.kind.cap());
            reader.limits(limits.clone());
            let mut decoder = reader.into_decoder()?;
            let (w, h) = decoder.dimensions();
            ensure!(
                w > 0 && h > 0 && w <= token.kind.cap() && h <= token.kind.cap(),
                "Invalid cached thumbnail dimensions"
            );
            ensure!(
                reserve(w as usize * h as usize * 4),
                crate::image_queue::PrefetchDeferred
            );
            limits.reserve(decoder.total_bytes())?;
            decoder.set_limits(limits)?;
            Ok(DynamicImage::from_decoder(decoder)?.into_rgba8())
        });
        match decoded {
            Ok(pixels)
                if Stamp::read(&token.source).as_ref() == Some(&token.stamp)
                    && token.epoch == self.core.epoch.load(Ordering::Relaxed) =>
            {
                self.core.hits.fetch_add(1, Ordering::Relaxed);
                if let Some(tx) = &self.tx {
                    let _ = tx.try_send(Command::Touch(token.key.clone()));
                }
                Ok(Some((pixels, dimensions)))
            }
            Err(e) if e.is::<crate::image_queue::PrefetchDeferred>() => Err(e),
            _ => Ok(None),
        }
    }
    pub fn store(&self, token: Token, pixels: &RgbaImage, dimensions: [u32; 2]) {
        self.enqueue(token, Payload::Pixels(pixels.clone()), dimensions);
    }
    fn enqueue(&self, token: Token, pixels: Payload, dimensions: [u32; 2]) {
        let Some(tx) = &self.tx else {
            return;
        };
        if self.core.budget.load(Ordering::Relaxed) == 0 {
            return;
        }
        let space = self.core.space_ok();
        self.core.check_disk(space);
        if !space {
            self.core.skipped.fetch_add(1, Ordering::Relaxed);
            self.core.lost.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut pending = self.core.pending.lock().unwrap();
        if !self.core.accepting.load(Ordering::Relaxed) {
            // Closing: whoever made it is to know it was not stored.
            self.core.lost.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if token.epoch != self.core.epoch.load(Ordering::Relaxed) {
            return;
        }
        let skipped = pending.insert(PendingWrite {
            token,
            pixels,
            dimensions,
        });
        self.core.skipped.fetch_add(skipped, Ordering::Relaxed);
        self.core.lost.fetch_add(skipped, Ordering::Relaxed);
        drop(pending);
        // A full control channel already wakes the writer. The pixels stay queued.
        let _ = tx.try_send(Command::Wake);
    }
    /// `store` for large images produced in bursts (first views). The caller,
    /// a background worker, encodes the image itself so only the compact
    /// result waits for the writer, and then waits (up to `patience`) for
    /// room instead of pushing an older pending image out.
    pub fn store_when_room(
        &self,
        token: Token,
        pixels: &RgbaImage,
        dimensions: [u32; 2],
        patience: Duration,
    ) {
        if self.tx.is_none() || self.core.budget.load(Ordering::Relaxed) == 0 {
            return;
        }
        let blob = match encode(pixels) {
            Ok(blob) => blob,
            Err(error) => {
                self.core.failed(1, &error);
                return;
            }
        };
        let bytes = blob.len();
        let deadline = Instant::now() + patience;
        loop {
            let room = {
                let pending = self.core.pending.lock().unwrap();
                pending.jobs.is_empty()
                    || (pending.jobs.len() < PENDING_ENTRIES
                        && pending.bytes + bytes <= PENDING_BYTES)
            };
            if room
                || Instant::now() >= deadline
                || !self.core.accepting.load(Ordering::Relaxed)
                || token.epoch != self.core.epoch.load(Ordering::Relaxed)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let size = [pixels.width(), pixels.height()];
        self.enqueue(token, Payload::Encoded { blob, size }, dimensions);
    }
    pub fn seal(&self) {
        let _pending = self.core.pending.lock().unwrap();
        self.core.accepting.store(false, Ordering::Relaxed);
    }
    pub fn wait_idle(&self, timeout: Duration) -> Result<(), String> {
        let Some(tx) = &self.tx else {
            return Ok(());
        };
        let deadline = Instant::now() + timeout;
        let (reply, rx) = bounded(1);
        tx.send_timeout(Command::Flush(reply), timeout)
            .map_err(|e| e.to_string())?;
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|e| e.to_string())
    }
    pub fn clear(&self) -> Result<(), String> {
        {
            let mut pending = self.core.pending.lock().unwrap();
            self.core.epoch.fetch_add(1, Ordering::Relaxed);
            pending.jobs.clear();
            pending.bytes = 0;
        }
        let Some(tx) = &self.tx else {
            return Ok(());
        };
        let (reply, rx) = bounded(1);
        tx.send(Command::Clear(reply)).map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }
    /// Makes the thumbnails stored at another longer side than `side`
    /// fit it, in the background: larger ones are made smaller from their
    /// stored copy (no image file is read), smaller ones (their image is
    /// larger) are removed, to be made again from the image when next
    /// needed. Replaces a run already going.
    pub fn remake(&self, side: u32) {
        self.start_remake(side, None, Vec::new());
    }
    /// As `remake`, for the thumbnails of these images only (an open
    /// folder): `name` is how the progress names them.
    pub fn remake_images<'a>(
        &self,
        side: u32,
        name: String,
        images: impl IntoIterator<Item = &'a PathBuf>,
    ) {
        let images: Vec<String> = images.into_iter().map(|p| source_name(p)).collect();
        self.start_remake(side, Some(name), images);
    }
    fn start_remake(&self, side: u32, only: Option<String>, images: Vec<String>) {
        let Some(tx) = &self.tx else {
            return;
        };
        let total = if only.is_some() {
            images.len() as u64
        } else {
            self.stats().entries
        };
        *self.core.remake.lock().unwrap() = Some(RemakeJob {
            progress: Remake {
                side,
                only,
                total,
                ..Default::default()
            },
            cursor: Vec::new(),
            images,
            next: 0,
            epoch: self.core.epoch.load(Ordering::Relaxed),
            stop: false,
        });
        let _ = tx.try_send(Command::Wake);
    }
    /// Stops the run (what was made stays made).
    pub fn stop_remake(&self) {
        if let Some(job) = self.core.remake.lock().unwrap().as_mut() {
            job.stop = true;
        }
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(Command::Wake);
        }
    }
    /// The run going or last finished, if any.
    pub fn remake_progress(&self) -> Option<Remake> {
        self.core
            .remake
            .lock()
            .unwrap()
            .as_ref()
            .map(|job| job.progress.clone())
    }
    /// Forgets a finished run's report.
    pub fn forget_remake(&self) {
        let mut remake = self.core.remake.lock().unwrap();
        if remake.as_ref().is_some_and(|job| job.progress.finished) {
            *remake = None;
        }
    }
    #[cfg(test)]
    pub(crate) fn flush(&self) {
        self.wait_idle(Duration::from_secs(10)).unwrap();
    }
}
/// A thumbnail as it is stored: encoded the same way and read back (the
/// Settings preview of the thumbnail sizes), with its stored bytes.
pub fn as_stored(pixels: &RgbaImage) -> Result<(RgbaImage, usize)> {
    let blob = encode(pixels)?;
    let format = if blob.starts_with(&[0xFF, 0xD8, 0xFF]) {
        image::ImageFormat::Jpeg
    } else {
        image::ImageFormat::Png
    };
    let back = image::load_from_memory_with_format(&blob, format)?.into_rgba8();
    Ok((back, blob.len()))
}
/// A stored thumbnail made smaller to `side` (longer side), stored the same
/// way; with its new longer side.
fn shrink_blob(blob: &[u8], side: u32) -> Result<(Vec<u8>, u32)> {
    let format = if blob.starts_with(&[0xFF, 0xD8, 0xFF]) {
        image::ImageFormat::Jpeg
    } else {
        image::ImageFormat::Png
    };
    let cap = Kind::Thumbnail.cap();
    let mut reader = image::ImageReader::with_format(Cursor::new(blob), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(cap);
    limits.max_image_height = Some(cap);
    limits.max_alloc = Some((cap as u64 * cap as u64 * 8).max(8 << 20));
    reader.limits(limits);
    let image = reader.decode()?;
    let size = crate::resize::fit([image.width(), image.height()], side);
    let small = crate::resize::lanczos(image, size)?.into_rgba8();
    Ok((encode(&small)?, size[0].max(size[1])))
}
impl Drop for ThumbnailCache {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            // Production close already waited up to five seconds. A blocked
            // optional-cache writer must not turn Drop into an unlimited wait.
            // Tests join to release SQLite handles before TempDir cleanup on Windows.
            #[cfg(test)]
            let _ = worker.join();
            #[cfg(not(test))]
            drop(worker);
        }
    }
}
/// Opaque pixels as JPEG (much smaller and faster than PNG for photos);
/// anything with transparency stays lossless PNG.
fn encode(pixels: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if pixels.pixels().all(|p| p[3] == 255) {
        let rgb = DynamicImage::ImageRgba8(pixels.clone()).into_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )?;
    } else {
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub)
            .write_image(
                pixels.as_raw(),
                pixels.width(),
                pixels.height(),
                image::ExtendedColorType::Rgba8,
            )?;
    }
    Ok(out)
}
impl Core {
    fn contains(&self, token: &Token) -> bool {
        self.read_with(|c| {
            c.query_row(
                "SELECT 1 FROM thumbnails WHERE key=?1",
                params![token.key],
                |_| Ok(()),
            )
            .optional()
        })
        .is_some()
    }
    /// A read-only connection to the cache of this version; `Ok(None)`
    /// when there is none (no file yet, another version).
    fn open_reader(&self) -> rusqlite::Result<Option<Connection>> {
        let Some(root) = &self.root else {
            return Ok(None);
        };
        let path = root.join(DATABASE);
        if !path.exists() {
            return Ok(None);
        }
        let c = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        c.busy_timeout(Duration::from_millis(20))?;
        let version: u32 = c.pragma_query_value(None, "user_version", |r| r.get(0))?;
        Ok((version == VERSION as u32).then_some(c))
    }
    /// `f` on the shared read-only connection. A brief lock (another
    /// connection opening or closing the file, its log being recovered or
    /// checkpointed: on Windows these hold readers off) is waited out for
    /// a moment; anything else reads as nothing stored.
    fn read_with<T>(&self, f: impl Fn(&Connection) -> rusqlite::Result<Option<T>>) -> Option<T> {
        let mut reader = self.reader.lock().unwrap();
        for attempt in 0..READ_TRIES {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(10 * u64::from(attempt)));
            }
            if reader.is_none() {
                match self.open_reader() {
                    Ok(Some(c)) => *reader = Some(c),
                    Ok(None) => return None,
                    Err(e) if sqlite_busy(&e) => continue,
                    Err(_) => return None,
                }
            }
            match f(reader.as_ref()?) {
                Ok(found) => return found,
                Err(e) if sqlite_busy(&e) => continue,
                Err(_) => return None,
            }
        }
        None
    }
    fn read(&self, token: &Token) -> Option<(Vec<u8>, [u32; 2])> {
        self.read_with(|c| {
            c.query_row(
                "SELECT png, source_width, source_height FROM thumbnails WHERE key=?1 AND size<=?2 AND length(png)<=?2",
                params![token.key, MAX_BLOB as i64],
                |row| {
                    let dimensions = [row.get::<_, u32>(1)?, row.get::<_, u32>(2)?];
                    Ok((row.get::<_, Vec<u8>>(0)?, dimensions))
                },
            )
            .optional()
        })
        .filter(|(_, d)| d.iter().all(|n| *n > 0))
    }
    /// What is stored, in all and in each share (watched folders' own),
    /// counted before the writer opens the file (it counts again then): on
    /// a connection of its own, read only.
    fn count_stored(&self) {
        let counted = (|| -> rusqlite::Result<Option<HashMap<String, (u64, u64)>>> {
            let Some(c) = self.open_reader()? else {
                return Ok(None);
            };
            c.busy_timeout(Duration::from_millis(500))?;
            let mut statement = c.prepare(
                "SELECT pool, COALESCE(SUM(size),0), COUNT(*) FROM thumbnails GROUP BY pool",
            )?;
            let rows = statement.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (
                        r.get::<_, i64>(1)?.max(0) as u64,
                        r.get::<_, i64>(2)?.max(0) as u64,
                    ),
                ))
            })?;
            Ok(Some(rows.collect::<rusqlite::Result<_>>()?))
        })();
        if let Ok(Some(counted)) = counted {
            let (bytes, entries) = counted
                .values()
                .fold((0, 0), |(b, e), (ub, ue)| (b + ub, e + ue));
            let mut usage = self.usage.lock().unwrap();
            // Unless the writer counted already.
            if usage.is_empty() {
                *usage = counted;
                self.bytes.store(bytes, Ordering::Relaxed);
                self.entries.store(entries, Ordering::Relaxed);
            }
        }
    }
    /// Whether thumbnails are being made at another size.
    fn remaking(&self) -> bool {
        self.remake
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|job| !job.progress.finished)
    }
    /// One turn of `ThumbnailCache::remake`: the next entries in key order
    /// (or the next images' entries).
    fn remake_step(&self, connection: &mut Option<Connection>) {
        let (side, batch) = {
            let mut remake = self.remake.lock().unwrap();
            let Some(job) = remake.as_mut().filter(|job| !job.progress.finished) else {
                return;
            };
            if job.stop
                || job.epoch != self.epoch.load(Ordering::Relaxed)
                || self.budget.load(Ordering::Relaxed) == 0
            {
                job.progress.finished = true;
                job.progress.stopped = true;
                return;
            }
            let batch = if job.progress.only.is_some() {
                let end = (job.next + REMAKE_BATCH).min(job.images.len());
                RemakeBatch::Images(job.images[job.next..end].to_vec())
            } else {
                RemakeBatch::After(job.cursor.clone())
            };
            (job.progress.side, batch)
        };
        let turn = self.remake_batch(connection, side, batch);
        let mut remake = self.remake.lock().unwrap();
        let Some(job) = remake.as_mut() else {
            return;
        };
        match turn {
            Ok(None) => job.progress.finished = true,
            Ok(Some(turn)) => {
                let p = &mut job.progress;
                p.examined += turn.examined;
                p.total = p.total.max(p.examined);
                p.shrunk += turn.shrunk;
                p.removed += turn.removed;
                p.failed += turn.failed;
                p.bytes_before += turn.bytes_before;
                p.bytes_after += turn.bytes_after;
                job.next += turn.examined as usize;
                job.cursor = turn.last;
            }
            // Another process writing: tried again on the next turn.
            Err(error) if others_at_it(&error) => {}
            Err(error) => {
                job.progress.finished = true;
                job.progress.error = Some(format!("{error:#}"));
            }
        }
    }
    /// The entries of `batch`: thumbnails larger than `side` made smaller,
    /// smaller ones whose image is larger removed. `None` when no entries
    /// (or images) are left.
    fn remake_batch(
        &self,
        connection: &mut Option<Connection>,
        side: u32,
        batch: RemakeBatch,
    ) -> Result<Option<RemakeTurn>> {
        let c = self.writer(connection)?;
        let cap = Kind::Thumbnail.cap();
        // Key, longer side made (0: before sizes were kept, at most `cap`),
        // the image's longer side, bytes, share; other kinds skipped.
        const COLUMNS: &str =
            "SELECT key, kind, side, MAX(source_width, source_height), size, pool FROM thumbnails";
        let row = |r: &rusqlite::Row| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, i64>(1)?.clamp(0, u32::MAX as i64) as u32,
                r.get::<_, i64>(2)?.clamp(0, u32::MAX as i64) as u32,
                r.get::<_, i64>(3)?.clamp(0, u32::MAX as i64) as u32,
                r.get::<_, i64>(4)?.max(0) as u64,
                r.get::<_, String>(5)?,
            ))
        };
        #[allow(clippy::type_complexity)]
        let (rows, mut turn): (Vec<(Vec<u8>, u32, u32, u32, u64, String)>, _) = match batch {
            RemakeBatch::After(cursor) => {
                let rows: Vec<_> = c
                    .prepare_cached(&format!("{COLUMNS} WHERE key > ?1 ORDER BY key LIMIT ?2"))?
                    .query_map(params![cursor, REMAKE_BATCH as i64], row)?
                    .collect::<rusqlite::Result<_>>()?;
                let Some(last) = rows.last().map(|row| row.0.clone()) else {
                    return Ok(None);
                };
                let turn = RemakeTurn {
                    examined: rows.len() as u64,
                    last,
                    ..Default::default()
                };
                (rows, turn)
            }
            RemakeBatch::Images(images) => {
                if images.is_empty() {
                    return Ok(None);
                }
                // By the source index: the folder's entries only.
                let marks = vec!["?"; images.len()].join(",");
                let rows: Vec<_> = c
                    .prepare(&format!("{COLUMNS} WHERE source IN ({marks})"))?
                    .query_map(rusqlite::params_from_iter(&images), row)?
                    .collect::<rusqlite::Result<_>>()?;
                let turn = RemakeTurn {
                    examined: images.len() as u64,
                    ..Default::default()
                };
                (rows, turn)
            }
        };
        let mut shrink = Vec::new();
        let mut remove = Vec::new();
        for (key, kind, made, image, size, pool) in rows {
            if kind != cap {
                continue;
            }
            let made = if made == 0 { cap.min(image) } else { made };
            if made > side {
                shrink.push((key, size, pool));
            } else if made < side.min(image) {
                remove.push((key, size, pool));
            }
        }
        let blobs: Vec<Option<Vec<u8>>> = shrink
            .iter()
            .map(|(key, ..)| {
                c.query_row(
                    "SELECT png FROM thumbnails WHERE key=?1",
                    params![key],
                    |r| r.get(0),
                )
                .optional()
            })
            .collect::<rusqlite::Result<_>>()?;
        // Decoding and resizing on a few threads (the writer waits).
        let threads = std::thread::available_parallelism()
            .map_or(2, |n| n.get())
            .clamp(1, 4);
        let per = blobs.len().div_ceil(threads).max(1);
        let made: Vec<Option<(Vec<u8>, u32)>> = std::thread::scope(|scope| {
            let parts: Vec<_> = blobs
                .chunks(per)
                .map(|part| {
                    scope.spawn(move || {
                        part.iter()
                            .map(|blob| {
                                let blob = blob.as_deref()?;
                                std::panic::catch_unwind(|| shrink_blob(blob, side))
                                    .ok()
                                    .and_then(Result::ok)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            parts
                .into_iter()
                .zip(blobs.chunks(per))
                .flat_map(|(part, blobs)| part.join().unwrap_or_else(|_| vec![None; blobs.len()]))
                .collect()
        });
        let mut usage = self.usage.lock().unwrap().clone();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut drop_entry = |key: &[u8], size: u64, pool: &str| -> Result<bool> {
            // Unchanged since it was read (not replaced meanwhile).
            let gone = tx.execute(
                "DELETE FROM thumbnails WHERE key=?1 AND size=?2",
                params![key, size as i64],
            )? == 1;
            if gone {
                let entry = usage.entry(pool.to_owned()).or_default();
                entry.0 = entry.0.saturating_sub(size);
                entry.1 = entry.1.saturating_sub(1);
            }
            Ok(gone)
        };
        for (key, size, pool) in &remove {
            if drop_entry(key, *size, pool)? {
                turn.removed += 1;
                turn.bytes_before += size;
            }
        }
        let mut replaced = Vec::new();
        for ((key, size, pool), made) in shrink.iter().zip(made) {
            match made {
                Some((blob, new_side)) => replaced.push((key, *size, pool, blob, new_side)),
                None => {
                    if drop_entry(key, *size, pool)? {
                        turn.failed += 1;
                    }
                }
            }
        }
        for (key, size, pool, blob, new_side) in replaced {
            let len = blob.len() as u64;
            if tx.execute(
                "UPDATE thumbnails SET png=?1, size=?2, side=?3 WHERE key=?4 AND size=?5",
                params![blob, len as i64, new_side, key, size as i64],
            )? == 1
            {
                let entry = usage.entry(pool.clone()).or_default();
                entry.0 = entry.0.saturating_sub(size) + len;
                turn.shrunk += 1;
                turn.bytes_before += size;
                turn.bytes_after += len;
            }
        }
        tx.commit()?;
        self.set_usage(usage);
        Ok(Some(turn))
    }
    /// The shares' totals after a change; one that has less than before may
    /// have room again.
    fn set_usage(&self, now: HashMap<String, (u64, u64)>) {
        let (bytes, entries) = now
            .values()
            .fold((0, 0), |(b, e), (ub, ue)| (b + ub, e + ue));
        let before = std::mem::replace(&mut *self.usage.lock().unwrap(), now.clone());
        self.bytes.store(bytes, Ordering::Relaxed);
        self.entries.store(entries, Ordering::Relaxed);
        self.refusing
            .lock()
            .unwrap()
            .retain(|name| now.get(name).map_or(0, |u| u.0) >= before.get(name).map_or(0, |u| u.0));
    }
    /// Counts failed writes and keeps the newest reason.
    fn failed(&self, count: u64, error: &anyhow::Error) {
        self.errors.fetch_add(count, Ordering::Relaxed);
        self.lost.fetch_add(count, Ordering::Relaxed);
        *self.last_error.lock().unwrap() = Some(format!("{error:#}"));
    }
    /// The cache's file with its tables, made if there is none.
    fn open_writer(root: &Path) -> Result<Connection> {
        fs::create_dir_all(root)?;
        let mut c = Connection::open(root.join(DATABASE))?;
        // (On a thread of its own: the window does not wait.)
        c.busy_timeout(Duration::from_millis(500))?;
        c.execute_batch("PRAGMA auto_vacuum=FULL; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=4096; PRAGMA journal_size_limit=8388608;")?;
        // All at once: another window may be at it too.
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS thumbnails(key BLOB PRIMARY KEY, png BLOB NOT NULL, size INTEGER NOT NULL, source_width INTEGER NOT NULL, source_height INTEGER NOT NULL, used INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS thumbnail_lru ON thumbnails(used); CREATE INDEX IF NOT EXISTS thumbnail_sizes ON thumbnails(size); PRAGMA user_version=1;")?;
        // Watched folders' shares: a column older versions leave as ''.
        let has_pool: bool = tx.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('thumbnails') WHERE name='pool'",
            [],
            |r| r.get::<_, i64>(0).map(|n| n > 0),
        )?;
        if !has_pool {
            tx.execute_batch("ALTER TABLE thumbnails ADD COLUMN pool TEXT NOT NULL DEFAULT '';")?;
        }
        // Each entry's image and kind (removing earlier versions and
        // removed images); '' for entries made before.
        let has_source: bool = tx.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('thumbnails') WHERE name='source'",
            [],
            |r| r.get::<_, i64>(0).map(|n| n > 0),
        )?;
        if !has_source {
            tx.execute_batch(
                "ALTER TABLE thumbnails ADD COLUMN source TEXT NOT NULL DEFAULT '';
                 ALTER TABLE thumbnails ADD COLUMN kind INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
        // Each entry's longer side in pixels (the thumbnail size it was
        // made at, or its image's if smaller); 0 for entries made before,
        // all at most 512 (`made_side`).
        let has_side: bool = tx.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('thumbnails') WHERE name='side'",
            [],
            |r| r.get::<_, i64>(0).map(|n| n > 0),
        )?;
        if !has_side {
            tx.execute_batch("ALTER TABLE thumbnails ADD COLUMN side INTEGER NOT NULL DEFAULT 0;")?;
        }
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS thumbnail_pool ON thumbnails(pool, used);
             CREATE INDEX IF NOT EXISTS thumbnail_source ON thumbnails(source);",
        )?;
        tx.commit()?;
        // The file's own number (see `ThumbnailCache::id`).
        let id: i64 = c.pragma_query_value(None, "application_id", |r| r.get(0))?;
        if id == 0 {
            c.pragma_update(None, "application_id", new_id())?;
        }
        c.busy_timeout(Duration::from_millis(25))?;
        Ok(c)
    }
    fn writer<'a>(&self, connection: &'a mut Option<Connection>) -> Result<&'a mut Connection> {
        // Once a session, before the first write: a damaged file (copied
        // while NoirView was writing it, a crash, a disk fault) is started
        // anew instead of failing every write.
        if connection.is_none() && !self.checked.swap(true, Ordering::Relaxed) {
            if let Some(root) = &self.root {
                let path = root.join(DATABASE);
                // Only a finding of damage: a check another NoirView process
                // keeps busy (its background watcher writing) is no reason
                // to empty the cache.
                // Checked only after a run that did not end in order (it
                // left its log): the check reads the whole file, minutes for
                // a large cache on a hard disk, so it also has a time limit.
                // Damage met later starts the cache anew all the same.
                let left_open =
                    fs::metadata(root.join("cache-v1.sqlite3-wal")).is_ok_and(|log| log.len() > 0);
                let damaged = path.exists()
                    && match Connection::open(&path) {
                        Ok(c) => {
                            let _ = c.busy_timeout(Duration::from_secs(2));
                            if left_open {
                                crate::catalog::damage_found_within(&c, DAMAGE_CHECK) == Some(true)
                            } else {
                                // The header alone (not a database at all).
                                c.pragma_query_value(None, "schema_version", |r| r.get::<_, i64>(0))
                                    .is_err_and(|e| damaged(&anyhow::Error::from(e)))
                            }
                        }
                        Err(e) => damaged(&anyhow::Error::from(e)),
                    };
                if damaged {
                    *self.reader.lock().unwrap() = None;
                    let renewed = self.remove_database();
                    *self.last_error.lock().unwrap() = Some(match renewed {
                        Ok(()) => "the cache file was damaged and has been started anew".into(),
                        Err(e) => {
                            format!("the cache file is damaged and could not be removed: {e:#}")
                        }
                    });
                }
            }
        }
        if connection.is_none() {
            let root = self.root.as_ref().unwrap();
            let c = crate::state::along_with_others(|| Self::open_writer(root))?;
            let (bytes, entries) = self.reload_usage(&c)?;
            self.bytes.store(bytes, Ordering::Relaxed);
            self.entries.store(entries, Ordering::Relaxed);
            self.needs_prune.store(true, Ordering::Relaxed);
            *connection = Some(c);
        }
        Ok(connection.as_mut().unwrap())
    }
    /// Checks a pending write (cache on, epoch, unchanged source, size) and
    /// encodes it; `None` when it is not to be stored.
    fn prepare(&self, job: &PendingWrite) -> Result<Option<Ready>> {
        let token = &job.token;
        if self.budget.load(Ordering::Relaxed) == 0
            || token.epoch != self.epoch.load(Ordering::Relaxed)
            // The colour setting changed meanwhile: this entry would replace
            // the one made with it.
            || token.colour != self.colour.load(Ordering::Relaxed)
            || Stamp::read(&token.source).as_ref() != Some(&token.stamp)
        {
            return Ok(None);
        }
        let size = match &job.pixels {
            Payload::Pixels(pixels) => [pixels.width(), pixels.height()],
            Payload::Encoded { size, .. } => *size,
        };
        ensure!(
            size[0] <= token.kind.cap() && size[1] <= token.kind.cap(),
            "Invalid thumbnail size"
        );
        let blob = match &job.pixels {
            Payload::Pixels(pixels) => encode(pixels)?,
            Payload::Encoded { blob, .. } => blob.clone(),
        };
        Ok(Some(Ready {
            key: token.key.clone(),
            source: token.source.clone(),
            source_name: source_name(&token.source),
            kind: token.kind.cap(),
            epoch: token.epoch,
            blob,
            dimensions: job.dimensions,
            side: size[0].max(size[1]),
        }))
    }
    /// Stores prepared entries in one transaction. Each goes to its watched
    /// folder's share (or the others'); the shares' totals are kept as running
    /// values, so storing does not slow down as the cache grows.
    fn store_batch(&self, connection: &mut Option<Connection>, ready: &[Ready]) -> Result<()> {
        let general = self.budget.load(Ordering::Relaxed);
        if general == 0 {
            return Ok(());
        }
        let c = self.writer(connection)?;
        let mut usage = self.usage.lock().unwrap().clone();
        let mut alerts = Vec::new();
        let mut stored = 0;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_micros()
            .min(i64::MAX as u128) as i64;
        let mut used: i64 =
            tx.query_row("SELECT COALESCE(MAX(used),0) FROM thumbnails", [], |r| {
                r.get(0)
            })?;
        for item in ready {
            if item.epoch != self.epoch.load(Ordering::Relaxed) {
                continue;
            }
            let pool = self.pool_of(&item.source);
            let (name, budget, evict) = match &pool {
                Some(p) => (p.name.clone(), p.budget, p.remove_oldest),
                None => (String::new(), general, true),
            };
            let len = item.blob.len() as u64;
            if budget == 0 {
                continue;
            }
            if item.blob.len() > budget.min(MAX_BLOB) {
                // Too large to keep: reported instead of vanishing silently.
                self.skipped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let previous: Option<(String, i64)> = tx
                .query_row(
                    "SELECT pool, size FROM thumbnails WHERE key=?1",
                    params![item.key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            // Earlier versions of the same image (edited, keywords saved):
            // no longer usable, so they go (and make room for this one).
            delete_versions(
                &tx,
                &item.source_name,
                Some(item.kind),
                Some(&item.key),
                &mut usage,
            )?;
            if !evict {
                // A full share without `remove_oldest` keeps what it has.
                let held = usage.get(&name).map_or(0, |u| u.0);
                let replaced = previous
                    .as_ref()
                    .filter(|(p, _)| *p == name)
                    .map_or(0, |(_, s)| (*s).max(0) as u64);
                if held - replaced.min(held) + len > budget as u64 {
                    self.refused.fetch_add(1, Ordering::Relaxed);
                    self.refusing.lock().unwrap().insert(name.clone());
                    if let Some(pool) = &pool {
                        alerts.push((pool.clone(), budget as u64 + 1));
                    }
                    continue;
                }
            }
            used = now.max(used + 1);
            tx.execute(
                "INSERT OR REPLACE INTO thumbnails(key,png,size,source_width,source_height,used,pool,source,kind,side) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    item.key,
                    item.blob,
                    len as i64,
                    item.dimensions[0],
                    item.dimensions[1],
                    used,
                    name,
                    item.source_name,
                    item.kind,
                    item.side
                ],
            )?;
            if let Some((old, size)) = previous {
                let entry = usage.entry(old).or_default();
                entry.0 = entry.0.saturating_sub(size.max(0) as u64);
                entry.1 = entry.1.saturating_sub(1);
            }
            let entry = usage.entry(name.clone()).or_default();
            entry.0 += len;
            entry.1 += 1;
            if evict {
                trim_running(&tx, budget, &name, &mut usage)?;
            }
            stored += 1;
            if let Some(pool) = &pool {
                alerts.push((pool.clone(), usage.get(&name).map_or(0, |u| u.0)));
            }
        }
        tx.commit()?;
        self.set_usage(usage);
        self.writes.fetch_add(stored, Ordering::Relaxed);
        for (pool, bytes) in alerts {
            self.check_alert(&pool, bytes);
        }
        Ok(())
    }
    /// Bytes and entries of every share, and of the whole cache.
    fn reload_usage(&self, c: &Connection) -> Result<(u64, u64)> {
        let mut statement = c.prepare(
            "SELECT pool, COALESCE(SUM(size),0), COUNT(*) FROM thumbnails GROUP BY pool",
        )?;
        let rows = statement.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        let mut usage = HashMap::new();
        let (mut bytes, mut entries) = (0, 0);
        for row in rows {
            let (pool, b, e) = row?;
            usage.insert(pool, (b.max(0) as u64, e.max(0) as u64));
            bytes += b.max(0) as u64;
            entries += e.max(0) as u64;
        }
        *self.usage.lock().unwrap() = usage;
        Ok((bytes, entries))
    }
    /// Moves existing entries into their watched folders' shares (one
    /// transaction).
    #[allow(clippy::type_complexity)]
    fn claim_all(
        &self,
        connection: &mut Option<Connection>,
        claims: &[(Vec<u8>, String, String, u32)],
    ) -> Result<()> {
        let c = self.writer(connection)?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut moved = Vec::new();
        for (key, pool, source, kind) in claims {
            // Earlier entries learn their image (for removals later).
            tx.execute(
                "UPDATE thumbnails SET source=?2, kind=?3 WHERE key=?1 AND source=''",
                params![key, source, kind],
            )?;
            if let Some(m) = Self::claim_one(&tx, key, pool)? {
                moved.push(m);
            }
        }
        tx.commit()?;
        for (old, pool, size) in moved {
            self.moved(old, &pool, size);
        }
        Ok(())
    }
    /// `(old share, new share, size)` when the entry moved.
    #[allow(clippy::type_complexity)]
    fn claim_one(c: &Connection, key: &[u8], pool: &str) -> Result<Option<(String, String, u64)>> {
        let row: Option<(String, i64)> = c
            .query_row(
                "SELECT pool, size FROM thumbnails WHERE key=?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((old, size)) = row.filter(|(old, _)| old != pool) else {
            return Ok(None);
        };
        c.execute(
            "UPDATE thumbnails SET pool=?2 WHERE key=?1",
            params![key, pool],
        )?;
        Ok(Some((old, pool.to_string(), size.max(0) as u64)))
    }
    /// Gives entries the key of their image's new state, and those of moved
    /// images their new name and share.
    fn rekey_all(&self, connection: &mut Option<Connection>, moves: &[Rekey]) -> Result<()> {
        let c = self.writer(connection)?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut moved = Vec::new();
        for m in moves {
            let done = tx.execute(
                "UPDATE OR IGNORE thumbnails SET key=?2 WHERE key=?1",
                params![m.old, m.new],
            )? > 0;
            if let Some((source, share)) = m.place.as_ref().filter(|_| done) {
                tx.execute(
                    "UPDATE thumbnails SET source=?2 WHERE key=?1",
                    params![m.new, source],
                )?;
                moved.extend(Self::claim_one(&tx, &m.new, share)?);
            }
        }
        tx.commit()?;
        {
            let mut claimed = self.claimed.lock().unwrap();
            for m in moves {
                if claimed.remove(&m.old) {
                    claimed.insert(m.new.clone());
                }
            }
        }
        for (old, share, size) in moved {
            self.moved(old, &share, size);
        }
        Ok(())
    }
    /// Deletes the entries of these sources (removed images).
    fn forget_all(
        &self,
        connection: &mut Option<Connection>,
        sources: &[String],
        unknown_in: &[String],
    ) -> Result<()> {
        let c = self.writer(connection)?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut usage = self.usage.lock().unwrap().clone();
        for source in sources {
            delete_versions(&tx, source, None, None, &mut usage)?;
        }
        for pool in unknown_in.iter().filter(|p| !p.is_empty()) {
            let (bytes, entries): (i64, i64) = tx.query_row(
                "SELECT COALESCE(SUM(size),0), COUNT(*) FROM thumbnails WHERE pool=?1 AND source=''",
                params![pool],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            tx.execute(
                "DELETE FROM thumbnails WHERE pool=?1 AND source=''",
                params![pool],
            )?;
            let entry = usage.entry(pool.clone()).or_default();
            entry.0 = entry.0.saturating_sub(bytes.max(0) as u64);
            entry.1 = entry.1.saturating_sub(entries.max(0) as u64);
        }
        tx.commit()?;
        self.set_usage(usage);
        Ok(())
    }
    /// Usage and alerts after an entry moved into `pool`.
    fn moved(&self, old: String, pool: &str, size: u64) {
        self.refusing.lock().unwrap().remove(&old);
        let bytes = {
            let mut usage = self.usage.lock().unwrap();
            let from = usage.entry(old).or_default();
            from.0 = from.0.saturating_sub(size);
            from.1 = from.1.saturating_sub(1);
            let to = usage.entry(pool.to_string()).or_default();
            to.0 += size;
            to.1 += 1;
            to.0
        };
        let share = self
            .pools
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.name == pool)
            .cloned();
        if pool.is_empty() && bytes > self.budget.load(Ordering::Relaxed) as u64 {
            self.needs_prune.store(true, Ordering::Relaxed);
        }
        if let Some(share) = share {
            if share.remove_oldest && bytes > share.budget as u64 {
                self.needs_prune.store(true, Ordering::Relaxed);
            }
            self.check_alert(&share, bytes);
        }
    }
    fn prune(&self, connection: &mut Option<Connection>) -> Result<()> {
        let budget = self.budget.load(Ordering::Relaxed);
        if budget == 0 {
            return Ok(());
        }
        let pools = self.pools.lock().unwrap().clone();
        let c = self.writer(connection)?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if self.pools_changed.swap(false, Ordering::Relaxed) {
            // A folder no longer watched gives its entries to the others.
            let names: Vec<String> = {
                let mut statement = tx.prepare("SELECT DISTINCT pool FROM thumbnails")?;
                let rows = statement.query_map([], |r| r.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for name in names {
                if !name.is_empty() && !pools.iter().any(|p| p.name == name) {
                    tx.execute("UPDATE thumbnails SET pool='' WHERE pool=?1", params![name])?;
                }
            }
        }
        trim(&tx, budget, "")?;
        for pool in pools.iter().filter(|p| p.remove_oldest) {
            trim(&tx, pool.budget, &pool.name)?;
        }
        let (bytes, entries) = self.reload_usage(&tx)?;
        tx.commit()?;
        self.bytes.store(bytes, Ordering::Relaxed);
        self.entries.store(entries, Ordering::Relaxed);
        // New budgets: a share that refused may have room again.
        self.refusing.lock().unwrap().clear();
        for pool in &pools {
            self.check_alert(pool, self.usage_of(&pool.name).0);
        }
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }
    fn remove_database(&self) -> Result<()> {
        if let Some(root) = &self.root {
            let path = root.join(DATABASE);
            if path.exists() {
                let cleared = (|| -> rusqlite::Result<()> {
                    let c = Connection::open(&path)?;
                    c.busy_timeout(Duration::from_millis(100))?;
                    c.execute("DELETE FROM thumbnails", [])?;
                    c.pragma_update(None, "application_id", new_id())?;
                    let _ = c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;");
                    Ok(())
                })();
                match cleared {
                    Ok(()) => {
                        self.set_usage(HashMap::new());
                        self.refusing.lock().unwrap().clear();
                        return Ok(());
                    }
                    Err(rusqlite::Error::SqliteFailure(e, _))
                        if matches!(
                            e.code,
                            rusqlite::ErrorCode::DatabaseCorrupt
                                | rusqlite::ErrorCode::NotADatabase
                        ) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            for name in [DATABASE, "cache-v1.sqlite3-wal", "cache-v1.sqlite3-shm"] {
                match fs::remove_file(root.join(name)) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        self.set_usage(HashMap::new());
        self.refusing.lock().unwrap().clear();
        Ok(())
    }
}
/// A new cache file's number: any but 0.
fn new_id() -> i32 {
    let mut hash = Sha256::new();
    hash.update(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_le_bytes(),
    );
    hash.update(std::process::id().to_le_bytes());
    let bytes = hash.finalize();
    i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) | 1
}
/// The cache file is damaged (not a database, or a broken one).
fn damaged(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<rusqlite::Error>().is_some_and(|e| {
            matches!(e, rusqlite::Error::SqliteFailure(code, _)
                if matches!(code.code, rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase))
        })
    })
}
/// SQLite's "busy" or "locked": another connection holds the file a moment.
fn sqlite_busy(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(code, _)
        if matches!(code.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked))
}
/// An image's path as stored with its entries (case-insensitive on Windows).
fn source_name(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('/', "\\").to_lowercase()
    } else {
        text.into_owned()
    }
}
/// Deletes the entries of `source` (of one `kind`, other than `keep`; all
/// when not given) and updates the shares' totals.
fn delete_versions(
    c: &Connection,
    source: &str,
    kind: Option<u32>,
    keep: Option<&[u8]>,
    usage: &mut HashMap<String, (u64, u64)>,
) -> Result<()> {
    if source.is_empty() {
        return Ok(());
    }
    let rows: Vec<(Vec<u8>, String, i64, u32)> = {
        let mut statement =
            c.prepare_cached("SELECT key, pool, size, kind FROM thumbnails WHERE source=?1")?;
        let rows = statement.query_map(params![source], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (key, pool, size, entry_kind) in rows {
        if kind.is_some_and(|k| k != entry_kind) || keep.is_some_and(|k| k == key.as_slice()) {
            continue;
        }
        c.execute("DELETE FROM thumbnails WHERE key=?1", params![key])?;
        let entry = usage.entry(pool).or_default();
        entry.0 = entry.0.saturating_sub(size.max(0) as u64);
        entry.1 = entry.1.saturating_sub(1);
    }
    Ok(())
}
/// The most entries a budget (bytes) holds: the bytes decide, the count is a
/// backstop (see `MAX_ENTRIES`).
fn entry_limit(budget: usize) -> u64 {
    MAX_ENTRIES.max(budget as u64 / ENTRY_FLOOR)
}
/// `trim` with the share's totals kept by the caller (no `SUM` over the
/// table): removes its least recently used entries down to `budget`.
fn trim_running(
    c: &Connection,
    budget: usize,
    pool: &str,
    usage: &mut HashMap<String, (u64, u64)>,
) -> Result<()> {
    let max_entries = entry_limit(budget);
    loop {
        let (bytes, entries) = usage.get(pool).copied().unwrap_or_default();
        if bytes <= budget as u64 && entries <= max_entries {
            return Ok(());
        }
        let Some((key, size)): Option<(Vec<u8>, i64)> = c
            .query_row(
                "SELECT key,size FROM thumbnails WHERE pool=?1 ORDER BY used,key LIMIT 1",
                params![pool],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        else {
            usage.insert(pool.to_string(), (0, 0));
            return Ok(());
        };
        c.execute("DELETE FROM thumbnails WHERE key=?1", [key])?;
        let entry = usage.entry(pool.to_string()).or_default();
        entry.0 = entry.0.saturating_sub(size.max(0) as u64);
        entry.1 = entry.1.saturating_sub(1);
    }
}
/// Removes the least recently used entries of one share (`pool`; '' for all
/// other folders) down to `budget`; returns that share's bytes and entries.
fn trim(c: &Connection, budget: usize, pool: &str) -> Result<(u64, u64)> {
    let (mut bytes, mut entries): (i64, i64) = c.query_row(
        "SELECT COALESCE(SUM(size),0),COUNT(*) FROM thumbnails WHERE pool=?1",
        params![pool],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let max_entries = entry_limit(budget).min(i64::MAX as u64) as i64;
    while bytes > budget.min(i64::MAX as usize) as i64 || entries > max_entries {
        let (key, size): (Vec<u8>, i64) = c.query_row(
            "SELECT key,size FROM thumbnails WHERE pool=?1 ORDER BY used,key LIMIT 1",
            params![pool],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        c.execute("DELETE FROM thumbnails WHERE key=?1", [key])?;
        bytes -= size;
        entries -= 1;
    }
    Ok((bytes.max(0) as u64, entries.max(0) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"source pixels").unwrap();
        path
    }
    fn pixels() -> RgbaImage {
        RgbaImage::from_fn(8, 12, |x, y| {
            image::Rgba([(x * 31) as u8, (y * 17) as u8, 90, (x * 20 + 80) as u8])
        })
    }
    fn pause(cache: &ThumbnailCache) -> Sender<()> {
        let (entered, ack) = bounded(1);
        let (release, wait) = bounded(1);
        cache
            .tx
            .as_ref()
            .unwrap()
            .send(Command::Pause(entered, wait))
            .unwrap();
        ack.recv_timeout(Duration::from_secs(5)).unwrap();
        release
    }
    #[test]
    fn an_entry_counts_as_made_while_it_waits_for_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.png");
        RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]))
            .save(&photo)
            .unwrap();
        let cache = ThumbnailCache::new(Some(dir.path().join("cache")), 64);
        let token = cache.token(&photo, Kind::Thumbnail).unwrap();
        let pixels = RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]));
        assert!(!cache.made(&token));
        let release = pause(&cache);
        let same = cache.token(&photo, Kind::Thumbnail).unwrap();
        cache.store_when_room(same, &pixels, [40, 30], Duration::ZERO);
        assert!(!cache.contains(&token));
        assert!(cache.made(&token), "in the queue");
        release.send(()).unwrap();
        // At no moment in between does it look missing.
        let until = Instant::now() + Duration::from_secs(5);
        while !cache.contains(&token) {
            assert!(cache.made(&token));
            assert!(Instant::now() < until);
        }
        cache.clear().unwrap();
        assert!(!cache.made(&token), "of the cache before it was cleared");
        let token = cache.token(&photo, Kind::Thumbnail).unwrap();
        assert!(!cache.made(&token));
    }
    /// The cache's kept totals, and a fresh sum over its table.
    fn totals_match(cache: &ThumbnailCache, root: &Path) {
        cache.flush();
        let c = Connection::open(root.join(DATABASE)).unwrap();
        let (bytes, entries): (i64, i64) = c
            .query_row(
                "SELECT COALESCE(SUM(size),0),COUNT(*) FROM thumbnails",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let s = cache.stats();
        assert_eq!((s.bytes, s.entries), (bytes as u64, entries as u64));
    }
    fn noisy(width: u32, height: u32, alpha: bool) -> RgbaImage {
        let mut seed = width * 31 + height;
        RgbaImage::from_fn(width, height, |_, _| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let a = if alpha { (seed >> 4) as u8 } else { 255 };
            image::Rgba([(seed >> 16) as u8, (seed >> 8) as u8, seed as u8, a])
        })
    }
    fn wait_remade(cache: &ThumbnailCache) -> Remake {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let progress = cache.remake_progress().unwrap();
            if progress.finished || Instant::now() > deadline {
                return progress;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn longer_side(cache: &ThumbnailCache, path: &Path, kind: Kind) -> Option<u32> {
        let token = cache.token(path, kind).unwrap();
        let (pixels, _) = cache.load(&token, |_| true).unwrap()?;
        Some(pixels.width().max(pixels.height()))
    }
    /// Several windows opened at the very first start make the files at the
    /// same moment.
    #[test]
    fn several_windows_make_the_databases_at_once() {
        const WINDOWS: usize = 4;
        let mut failed = std::collections::BTreeMap::<String, usize>::new();
        for _ in 0..25 {
            let dir = tempfile::tempdir().unwrap();
            let image = source(dir.path(), "image.jpg");
            let ready = std::sync::Barrier::new(WINDOWS);
            let window = || {
                let mut failed = vec![];
                ready.wait();
                let index = dir.path().join("keyword-index.sqlite3");
                if let Err(e) = crate::keyword_index::KeywordIndex::open(&index) {
                    failed.push(format!("keywords: {e:#}"));
                }
                ready.wait();
                let state = dir.path().join("watch.sqlite3");
                if let Err(e) = crate::watch::source::StateDb::open(&state) {
                    failed.push(format!("watcher: {e:#}"));
                }
                let cache = ThumbnailCache::new(Some(dir.path().join("cache")), 64);
                let token = cache.token(&image, Kind::Thumbnail).unwrap();
                let small = noisy(64, 48, false);
                ready.wait();
                cache.store(
                    cache.token(&image, Kind::Thumbnail).unwrap(),
                    &small,
                    [4000, 3000],
                );
                cache.wait_idle(Duration::from_secs(10)).unwrap();
                failed.extend(cache.stats().last_error.map(|e| format!("cache: {e}")));
                if cache.load(&token, |_| true).unwrap().is_none() {
                    failed.push("cache: nothing stored".into());
                }
                failed
            };
            std::thread::scope(|s| {
                let windows: Vec<_> = (0..WINDOWS).map(|_| s.spawn(window)).collect();
                for e in windows.into_iter().flat_map(|w| w.join().unwrap()) {
                    *failed.entry(e).or_default() += 1;
                }
            });
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }
    #[test]
    fn a_read_waits_out_a_brief_lock() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let image = source(dir.path(), "image.jpg");
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        cache.store(
            cache.token(&image, Kind::Thumbnail).unwrap(),
            &noisy(512, 384, false),
            [4000, 3000],
        );
        cache.wait_idle(Duration::from_secs(10)).unwrap();
        drop(cache);
        // Another connection holds the whole file (as one opening, closing
        // or checkpointing it does for a moment on Windows).
        let locker = Connection::open(root.join(DATABASE)).unwrap();
        locker
            .pragma_update(None, "locking_mode", "EXCLUSIVE")
            .unwrap();
        locker
            .execute_batch("BEGIN IMMEDIATE; UPDATE thumbnails SET used=used; COMMIT;")
            .unwrap();
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let token = cache.token(&image, Kind::Thumbnail).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(locker);
        });
        let read = cache.load(&token, |_| true).unwrap();
        release.join().unwrap();
        assert_eq!(read.map(|(p, d)| (p.width(), d)), Some((512, [4000, 3000])));
    }
    #[test]
    fn what_is_stored_is_counted_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let image = source(dir.path(), "image.jpg");
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        cache.store(
            cache.token(&image, Kind::Thumbnail).unwrap(),
            &noisy(512, 384, false),
            [4000, 3000],
        );
        cache.wait_idle(Duration::from_secs(10)).unwrap();
        let stored = cache.stats();
        assert_eq!(stored.entries, 1);
        drop(cache);
        // Opened again: counted before anything is written.
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let deadline = Instant::now() + Duration::from_secs(10);
        while cache.stats().entries == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cache.stats().entries, 1);
        assert_eq!(cache.stats().bytes, stored.bytes);
        assert_eq!(cache.stats().writes, 0);
        // No file is made for an empty cache that is only opened.
        let empty = dir.path().join("empty");
        let cache = ThumbnailCache::new(Some(empty.clone()), 64);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(cache.stats().entries, 0);
        assert!(!empty.join(DATABASE).exists());
    }
    #[test]
    fn a_watched_folders_share_is_counted_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let watched = dir.path().join("watched");
        fs::create_dir_all(&watched).unwrap();
        let pools = || vec![Pool::new(&watched, true, 64, false)];
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        cache.set_pools(pools());
        for name in ["a.jpg", "b.jpg"] {
            let image = source(&watched, name);
            cache.store(
                cache.token(&image, Kind::Thumbnail).unwrap(),
                &noisy(512, 384, false),
                [4000, 3000],
            );
        }
        let elsewhere = source(dir.path(), "c.jpg");
        cache.store(
            cache.token(&elsewhere, Kind::Thumbnail).unwrap(),
            &noisy(512, 384, false),
            [4000, 3000],
        );
        cache.flush();
        let share = cache.pool_usage(&watched);
        assert_eq!(share.1, 2);
        let general = cache.general_usage();
        assert_eq!(general.1, 1);
        drop(cache);
        // Opened again: each share counted before the writer opens the file
        // (the watched folder's row in Settings).
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let deadline = Instant::now() + Duration::from_secs(10);
        while cache.stats().entries == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cache.pool_usage(&watched), share);
        assert_eq!(cache.general_usage(), general);
        // The writer counts again when it opens: the same.
        cache.set_pools(pools());
        cache.flush();
        assert_eq!(cache.pool_usage(&watched), share);
        assert_eq!(cache.general_usage(), general);
        assert_eq!(cache.stats().writes, 0);
    }
    #[test]
    fn one_folders_thumbnails_are_made_again_and_no_others() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let folder = dir.path().join("folder");
        fs::create_dir_all(&folder).unwrap();
        let inside: Vec<PathBuf> = (0..(REMAKE_BATCH + 6))
            .map(|i| source(&folder, &format!("{i:03}.jpg")))
            .collect();
        let outside = source(dir.path(), "outside.jpg");
        for path in inside.iter().chain([&outside]) {
            cache.store(
                cache.token(path, Kind::Thumbnail).unwrap(),
                &noisy(64, 48, false),
                [4000, 3000],
            );
        }
        // Made at 512 px (a small stand-in: what counts is the size kept).
        cache.flush();
        Connection::open(root.join(DATABASE))
            .unwrap()
            .execute("UPDATE thumbnails SET side=512", [])
            .unwrap();
        let big = &inside[3];
        cache.store(
            cache.token(big, Kind::Thumbnail).unwrap(),
            &noisy(512, 384, false),
            [4000, 3000],
        );
        let outside_big = source(dir.path(), "outside-big.jpg");
        cache.store(
            cache.token(&outside_big, Kind::Thumbnail).unwrap(),
            &noisy(512, 384, false),
            [4000, 3000],
        );
        cache.flush();
        // Listed but never stored: looked at all the same.
        let mut listed = inside.clone();
        listed.push(folder.join("not-stored.jpg"));

        cache.remake_images(256, "folder".into(), &listed);
        let done = wait_remade(&cache);
        assert!(
            done.finished && !done.stopped && done.error.is_none(),
            "{done:?}"
        );
        assert_eq!(done.only.as_deref(), Some("folder"));
        assert_eq!(
            (done.examined, done.total),
            (listed.len() as u64, listed.len() as u64)
        );
        // The folder's (in more than one turn) are 256 px, and only those.
        assert_eq!(done.shrunk, inside.len() as u64, "{done:?}");
        assert_eq!(longer_side(&cache, big, Kind::Thumbnail), Some(256));
        assert_eq!(
            longer_side(&cache, &outside_big, Kind::Thumbnail),
            Some(512)
        );
        let side_of = |path: &Path| -> i64 {
            Connection::open(root.join(DATABASE))
                .unwrap()
                .query_row(
                    "SELECT side FROM thumbnails WHERE key=?1",
                    params![cache.token(path, Kind::Thumbnail).unwrap().key],
                    |r| r.get(0),
                )
                .unwrap()
        };
        // The stand-in in the second turn: its size as it is now is kept.
        assert_eq!(side_of(&inside[REMAKE_BATCH + 5]), 64);
        assert_eq!(side_of(&outside), 512);
        totals_match(&cache, &root);
    }
    #[test]
    fn thumbnails_are_made_again_at_another_size_from_their_stored_copies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let big = source(dir.path(), "big.jpg");
        let clear = source(dir.path(), "clear.png");
        let small = source(dir.path(), "small.jpg");
        let older = source(dir.path(), "older.jpg");
        let made_small = source(dir.path(), "made-small.jpg");
        let token = |path: &Path, kind| cache.token(path, kind).unwrap();
        cache.store(
            token(&big, Kind::Thumbnail),
            &noisy(512, 384, false),
            [4000, 3000],
        );
        cache.store(
            token(&clear, Kind::Thumbnail),
            &noisy(512, 256, true),
            [2048, 1024],
        );
        // Its image is smaller than any size: nothing to do.
        cache.store(
            token(&small, Kind::Thumbnail),
            &noisy(200, 150, false),
            [200, 150],
        );
        cache.store(
            token(&older, Kind::Thumbnail),
            &noisy(384, 512, false),
            [3000, 4000],
        );
        // Made while the size was 256 px.
        cache.store(
            token(&made_small, Kind::Thumbnail),
            &noisy(256, 192, false),
            [4000, 3000],
        );
        // Previews are another kind: never touched.
        cache.store(
            token(&big, Kind::Preview),
            &noisy(1024, 768, false),
            [4000, 3000],
        );
        cache.flush();
        // An entry from before sizes were kept (made at 512 px).
        let key = token(&older, Kind::Thumbnail).key;
        Connection::open(root.join(DATABASE))
            .unwrap()
            .execute("UPDATE thumbnails SET side=0 WHERE key=?1", params![key])
            .unwrap();
        let before = cache.stats().bytes;

        cache.remake(256);
        let done = wait_remade(&cache);
        assert!(
            done.finished && !done.stopped && done.error.is_none(),
            "{done:?}"
        );
        assert_eq!(
            (done.shrunk, done.removed, done.failed),
            (3, 0, 0),
            "{done:?}"
        );
        assert_eq!(done.examined, 6);
        assert!(done.bytes_after < done.bytes_before / 2, "{done:?}");
        assert_eq!(longer_side(&cache, &big, Kind::Thumbnail), Some(256));
        assert_eq!(longer_side(&cache, &clear, Kind::Thumbnail), Some(256));
        assert_eq!(longer_side(&cache, &older, Kind::Thumbnail), Some(256));
        assert_eq!(longer_side(&cache, &small, Kind::Thumbnail), Some(200));
        assert_eq!(longer_side(&cache, &made_small, Kind::Thumbnail), Some(256));
        assert_eq!(longer_side(&cache, &big, Kind::Preview), Some(1024));
        // Transparency stays exact PNG.
        let (pixels, _) = cache
            .load(&token(&clear, Kind::Thumbnail), |_| true)
            .unwrap()
            .unwrap();
        assert!(pixels.pixels().any(|p| p[3] < 255));
        totals_match(&cache, &root);
        assert!(cache.stats().bytes < before);

        // Larger again: the smaller entries of larger images go (made again
        // from the image when needed); the small image's stays.
        cache.remake(384);
        let done = wait_remade(&cache);
        assert_eq!((done.shrunk, done.removed), (0, 4), "{done:?}");
        for path in [&big, &clear, &older, &made_small] {
            assert!(!cache.contains(&token(path, Kind::Thumbnail)), "{path:?}");
        }
        assert_eq!(longer_side(&cache, &small, Kind::Thumbnail), Some(200));
        assert_eq!(longer_side(&cache, &big, Kind::Preview), Some(1024));
        totals_match(&cache, &root);

        // Stopped: it ends at once and reports it.
        cache.store(
            token(&big, Kind::Thumbnail),
            &noisy(384, 288, false),
            [4000, 3000],
        );
        cache.flush();
        let pause = pause(&cache);
        cache.remake(256);
        cache.stop_remake();
        drop(pause);
        let done = wait_remade(&cache);
        assert!(done.finished && done.stopped, "{done:?}");
        assert_eq!(longer_side(&cache, &big, Kind::Thumbnail), Some(384));
        cache.forget_remake();
        assert_eq!(cache.remake_progress(), None);
    }
    #[test]
    fn the_byte_budget_not_the_entry_count_decides_what_fits() {
        // 4 GiB of ~35 KiB thumbnails is about 120 000; the count once
        // stopped at 65 536 (it assumed 64 KiB each).
        let gib = 1usize << 30;
        for (budget, average) in [(4 * gib, 35 << 10), (gib, 9 << 10), (gib / 2, 35 << 10)] {
            assert!(entry_limit(budget) >= (budget / average) as u64, "{budget}");
        }
        assert_eq!(entry_limit(0), MAX_ENTRIES);
        assert_eq!(entry_limit(usize::MAX), usize::MAX as u64 / ENTRY_FLOOR);
    }
    #[test]
    fn keys_follow_the_colour_management_setting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        std::fs::write(&path, b"x").unwrap();
        let cache = ThumbnailCache::new(Some(dir.path().join("cache")), 64);
        let on = cache.token(&path, Kind::Thumbnail).unwrap().key;
        cache.set_colour_managed(false);
        let off = cache.token(&path, Kind::Thumbnail).unwrap().key;
        assert_ne!(on, off);
        cache.set_colour_managed(true);
        assert_eq!(cache.token(&path, Kind::Thumbnail).unwrap().key, on);
    }
    #[test]
    fn entries_stay_current_when_only_the_keywords_of_their_image_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), "tagged");
        let other = source(dir.path(), "changed");
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        for p in [&path, &other] {
            cache.store(
                cache.token(p, Kind::Thumbnail).unwrap(),
                &pixels(),
                [80, 120],
            );
        }
        cache.flush();
        // Keywords written: the file's size and time change, its pixels not.
        let before = cache.before_rewrite(&path);
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&path, b"source pixels and keywords").unwrap();
        cache.after_rewrite(before);
        // Changed some other way: made again.
        fs::write(&other, b"other pixels, longer").unwrap();
        cache.flush();
        assert!(cache.contains(&cache.token(&path, Kind::Thumbnail).unwrap()));
        assert!(!cache.contains(&cache.token(&other, Kind::Thumbnail).unwrap()));
        assert_eq!(cache.stats().entries, 2);
    }
    #[test]
    fn kept_totals_match_the_table_after_inserts_replacements_evictions_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let paths: Vec<PathBuf> = (0..12)
            .map(|i| source(dir.path(), &format!("s{i}")))
            .collect();
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let store = |cache: &ThumbnailCache, path: &Path, side: u32| {
            let pixels = RgbaImage::from_fn(side, side, |x, y| {
                image::Rgba([(x * 7) as u8, (y * 5) as u8, 30, 255])
            });
            cache.store(
                cache.token(path, Kind::Thumbnail).unwrap(),
                &pixels,
                [side, side],
            );
        };
        for path in &paths[..6] {
            store(&cache, path, 16);
        }
        totals_match(&cache, &root);
        // The same keys again at another size (replacements).
        for path in &paths[..3] {
            store(&cache, path, 48);
        }
        totals_match(&cache, &root);
        // A small budget evicts the oldest.
        let room = cache.stats().bytes as usize / 2;
        cache.core.budget.store(room, Ordering::Relaxed);
        for path in &paths[6..] {
            store(&cache, path, 16);
        }
        totals_match(&cache, &root);
        assert!(cache.stats().bytes as usize <= room);
        drop(cache);
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        store(&cache, &paths[0], 20);
        totals_match(&cache, &root);
    }
    #[test]
    fn a_background_producer_waits_for_a_slow_writer_and_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..300)
            .map(|i| source(dir.path(), &format!("b{i}")))
            .collect();
        let cache = Arc::new(ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64));
        // The writer is held (a slow hard disk) while the producer runs.
        let release = pause(&cache);
        let producer = {
            let (cache, paths) = (cache.clone(), paths.clone());
            std::thread::spawn(move || {
                for path in &paths {
                    let token = cache.token(path, Kind::Thumbnail).unwrap();
                    cache.store_when_room(token, &pixels(), [80, 120], Duration::from_secs(20));
                }
            })
        };
        std::thread::sleep(Duration::from_millis(150));
        release.send(()).unwrap();
        producer.join().unwrap();
        cache.flush();
        assert_eq!(cache.stats().skipped, 0);
        for path in &paths {
            assert!(cache.contains(&cache.token(path, Kind::Thumbnail).unwrap()));
        }
    }
    /// A watched folder and a cache with a share of `mb` for it.
    fn watched_cache(dir: &Path, mb: usize) -> (PathBuf, ThumbnailCache) {
        let watched = dir.join("watched");
        fs::create_dir_all(&watched).unwrap();
        let cache = ThumbnailCache::new(Some(dir.join("thumbnails")), 64);
        cache.set_pools(vec![Pool::new(&watched, true, mb, false)]);
        (watched, cache)
    }
    fn stored(cache: &ThumbnailCache, path: &Path) -> bool {
        cache.contains(&cache.token(path, Kind::Thumbnail).unwrap())
    }
    fn put(cache: &ThumbnailCache, path: &Path) {
        let token = cache.token(path, Kind::Thumbnail).unwrap();
        cache.store(token, &pixels(), [80, 120]);
        cache.flush();
    }
    #[test]
    fn a_moved_images_thumbnail_goes_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let (watched, cache) = watched_cache(dir.path(), 64);
        let a = source(dir.path(), "a");
        put(&cache, &a);
        assert_eq!(cache.pool_usage(&watched).1, 0);
        let b = watched.join("b.png");
        fs::copy(&a, &b).unwrap();
        cache.follow_move(&a, &b);
        fs::remove_file(&a).unwrap();
        // The watcher tells that the image left its folder.
        cache.forget(&a);
        cache.flush();
        assert!(stored(&cache, &b));
        // In the new folder's share, and known by its new name.
        assert_eq!(cache.pool_usage(&watched).1, 1);
        assert_eq!(cache.general_usage().1, 0);
        fs::remove_file(&b).unwrap();
        cache.forget(&b);
        cache.flush();
        assert_eq!(cache.stats().entries, 0);
    }
    #[test]
    fn an_emptied_cache_has_another_number() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        assert_eq!(cache.id(), Some(0));
        let a = source(dir.path(), "a");
        put(&cache, &a);
        let first = cache.id().unwrap();
        assert_ne!(first, 0);
        put(&cache, &a);
        assert_eq!(cache.id(), Some(first));
        cache.clear().unwrap();
        let second = cache.id().unwrap();
        assert!(second != 0 && second != first);
    }
    #[test]
    fn a_full_share_takes_new_entries_once_something_leaves_it() {
        let dir = tempfile::tempdir().unwrap();
        let (watched, cache) = watched_cache(dir.path(), 64);
        let w: Vec<PathBuf> = (0..4).map(|i| source(&watched, &format!("w{i}"))).collect();
        put(&cache, &w[0]);
        let size = cache.stats().bytes as usize;
        let mut pool = Pool::new(&watched, true, 64, false);
        pool.budget = size * 2 + size / 2;
        cache.set_pools(vec![pool]);
        put(&cache, &w[1]);
        put(&cache, &w[2]);
        assert_eq!((cache.refused(), cache.lost()), (1, 0));
        assert!(!cache.has_room_for(&w[2]) && !cache.has_room_again(&watched));
        // An image edited: its new thumbnail takes the earlier one's place.
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&w[0], b"edited source pixels").unwrap();
        assert!(cache.has_room_for_token(&cache.token(&w[0], Kind::Thumbnail).unwrap()));
        put(&cache, &w[0]);
        assert!(stored(&cache, &w[0]));
        // One removed: there is room again.
        fs::remove_file(&w[1]).unwrap();
        cache.forget(&w[1]);
        cache.flush();
        assert!(cache.has_room_for(&w[2]) && cache.has_room_again(&watched));
        put(&cache, &w[2]);
        assert!(stored(&cache, &w[2]));
    }
    #[test]
    fn pixels_of_the_earlier_colour_setting_replace_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        let a = source(dir.path(), "a");
        cache.set_colour_managed(false);
        let old = cache.token(&a, Kind::Thumbnail).unwrap();
        assert!(!old.colour());
        // The setting changes while the image is being decoded.
        cache.set_colour_managed(true);
        put(&cache, &a);
        cache.store(old, &pixels(), [80, 120]);
        cache.flush();
        assert!(stored(&cache, &a), "the current entry stays");
        assert_eq!(cache.stats().entries, 1);
        assert!(cache.token_for(&a, Kind::Thumbnail, false).is_none());
        assert!(cache.token_for(&a, Kind::Thumbnail, true).is_some());
    }
    #[test]
    fn entries_of_a_cache_not_in_use_follow_a_keyword_save() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbnailCache::new(Some(dir.path().join("proxies")), 64);
        let a = source(dir.path(), "a");
        put(&cache, &a);
        cache.configure(0);
        let before = cache.before_rewrite(&a);
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&a, b"the same pixels, other keywords").unwrap();
        cache.after_rewrite(before);
        cache.flush();
        cache.configure(64);
        assert!(stored(&cache, &a));
    }
    #[test]
    fn a_folder_that_is_away_keeps_its_thumbnails() {
        let dir = tempfile::tempdir().unwrap();
        let (watched, cache) = watched_cache(dir.path(), 64);
        let a = source(&watched, "a");
        put(&cache, &a);
        // The drive goes away; an empty folder is left where it was.
        let away = dir.path().join("away");
        fs::rename(&watched, &away).unwrap();
        cache.sweep(&watched, true);
        fs::create_dir(&watched).unwrap();
        cache.sweep(&watched, true);
        cache.flush();
        assert_eq!(cache.pool_usage(&watched).1, 1);
        fs::remove_dir(&watched).unwrap();
        fs::rename(&away, &watched).unwrap();
        cache.sweep(&watched, true);
        cache.flush();
        assert!(stored(&cache, &a));
    }
    #[test]
    fn a_closed_cache_leaves_an_empty_log() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let log = || fs::metadata(root.join("cache-v1.sqlite3-wal")).map_or(0, |m| m.len());
        put(&cache, &source(dir.path(), "a"));
        put(&cache, &source(dir.path(), "b"));
        assert!(log() > 0, "in use");
        cache.seal();
        cache.wait_idle(Duration::from_secs(5)).unwrap();
        assert_eq!(log(), 0);
        // Anything given to it now is known not to be stored.
        let token = cache
            .token(&source(dir.path(), "c"), Kind::Thumbnail)
            .unwrap();
        cache.store(token, &pixels(), [80, 120]);
        assert_eq!(cache.lost(), 1);
    }
    #[test]
    fn a_damaged_cache_file_is_started_anew() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(DATABASE), vec![0x5au8; 64 * 1024]).unwrap();
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let a = source(dir.path(), "a");
        let token = cache.token(&a, Kind::Thumbnail).unwrap();
        cache.store(token, &pixels(), [80, 120]);
        cache.flush();
        assert!(cache.contains(&cache.token(&a, Kind::Thumbnail).unwrap()));
        assert_eq!(cache.stats().errors, 0);
        assert!(cache
            .stats()
            .last_error
            .is_some_and(|e| e.contains("started anew")));
    }
    #[test]
    fn a_cache_busy_in_another_process_is_not_taken_for_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let a = source(dir.path(), "a");
        let b = source(dir.path(), "b");
        {
            let cache = ThumbnailCache::new(Some(root.clone()), 64);
            cache.store(
                cache.token(&a, Kind::Thumbnail).unwrap(),
                &pixels(),
                [80, 120],
            );
            cache.flush();
        }
        // Another NoirView process holds the file a moment (its watcher
        // writing) just as this one checks it.
        let (held, hold) = std::sync::mpsc::channel();
        let other = {
            let path = root.join(DATABASE);
            std::thread::spawn(move || {
                let c = Connection::open(path).unwrap();
                c.execute_batch(
                    "PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; UPDATE thumbnails SET used=used;",
                )
                .unwrap();
                held.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(150));
                c.execute_batch("COMMIT;").unwrap();
            })
        };
        hold.recv().unwrap();
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        cache.store(
            cache.token(&b, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        other.join().unwrap();
        // Nothing was emptied: the image stored before is still there.
        assert!(cache.contains(&cache.token(&a, Kind::Thumbnail).unwrap()));
        assert!(cache.contains(&cache.token(&b, Kind::Thumbnail).unwrap()));
        assert!(cache.stats().last_error.is_none());
    }
    #[test]
    fn earlier_versions_and_removed_images_leave_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let watched = dir.path().join("watched");
        fs::create_dir_all(&watched).unwrap();
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        cache.set_pools(vec![Pool::new(&watched, true, 64, false)]);
        let a = source(&watched, "a");
        let b = source(&watched, "b");
        let store = |path: &Path, kind: Kind| {
            cache.store(cache.token(path, kind).unwrap(), &pixels(), [80, 120]);
            cache.flush();
        };
        store(&a, Kind::Thumbnail);
        store(&a, Kind::Preview);
        store(&b, Kind::Thumbnail);
        assert_eq!(cache.pool_usage(&watched).1, 3);
        // `a` edited (its keywords saved, say): the new thumbnail replaces the
        // old one; its preview of the earlier state stays until it is made again.
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&a, b"edited source pixels").unwrap();
        store(&a, Kind::Thumbnail);
        assert_eq!(cache.pool_usage(&watched).1, 3);
        // `b` removed while watched: told by the watcher.
        fs::remove_file(&b).unwrap();
        cache.forget(&b);
        cache.flush();
        assert_eq!(cache.pool_usage(&watched).1, 2);
        // `a` removed while nothing watched: found by a sweep (of a folder
        // that has something: an empty one may be a drive's mount point).
        fs::write(watched.join("notes.txt"), b"x").unwrap();
        fs::remove_file(&a).unwrap();
        cache.sweep(&watched, false);
        cache.flush();
        assert_eq!(cache.pool_usage(&watched).1, 0);
        let s = cache.stats();
        assert_eq!((s.entries, s.bytes), (0, 0));
    }
    #[test]
    fn a_full_check_sweep_drops_entries_of_images_never_seen_again() {
        let dir = tempfile::tempdir().unwrap();
        let watched = dir.path().join("watched");
        fs::create_dir_all(&watched).unwrap();
        let root = dir.path().join("thumbnails");
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let kept = source(&watched, "kept");
        let gone = source(&watched, "gone");
        for path in [&kept, &gone] {
            cache.store(
                cache.token(path, Kind::Thumbnail).unwrap(),
                &pixels(),
                [80, 120],
            );
        }
        cache.flush();
        // Entries from before images were recorded with them.
        Connection::open(root.join(DATABASE))
            .unwrap()
            .execute("UPDATE thumbnails SET source='', kind=0", [])
            .unwrap();
        cache.set_pools(vec![Pool::new(&watched, true, 64, false)]);
        cache.flush();
        fs::remove_file(&gone).unwrap();
        // The full check meets the image that still exists...
        cache.claim(&cache.token(&kept, Kind::Thumbnail).unwrap());
        // ...and then sweeps: the entry nobody claimed goes.
        cache.sweep(&watched, true);
        cache.flush();
        assert_eq!(cache.pool_usage(&watched).1, 1);
        assert!(cache.contains(&cache.token(&kept, Kind::Thumbnail).unwrap()));
    }
    #[test]
    fn a_visible_tile_never_waits_for_a_full_write_queue() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        let release = pause(&cache);
        for i in 0..PENDING_ENTRIES + 10 {
            let path = source(dir.path(), &format!("v{i}"));
            cache.store(
                cache.token(&path, Kind::Thumbnail).unwrap(),
                &pixels(),
                [80, 120],
            );
        }
        let started = Instant::now();
        let visible = source(dir.path(), "visible");
        cache.store(
            cache.token(&visible, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        assert!(started.elapsed() < Duration::from_millis(100));
        release.send(()).unwrap();
        cache.flush();
        assert!(cache.contains(&cache.token(&visible, Kind::Thumbnail).unwrap()));
    }
    #[test]
    fn opaque_tiles_use_compact_jpeg_and_alpha_tiles_stay_exact_png() {
        let opaque = RgbaImage::from_fn(512, 341, |x, y| {
            image::Rgba([(x / 2) as u8, (y / 2) as u8, ((x + y) / 4) as u8, 255])
        });
        let jpeg = encode(&opaque).unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8, 0xFF]));
        let png_size = {
            let mut out = Vec::new();
            PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub)
                .write_image(opaque.as_raw(), 512, 341, image::ExtendedColorType::Rgba8)
                .unwrap();
            out.len()
        };
        assert!(jpeg.len() * 3 < png_size, "{} vs {png_size}", jpeg.len());
        let mut alpha = opaque.clone();
        alpha.put_pixel(3, 4, image::Rgba([1, 2, 3, 77]));
        let png = encode(&alpha).unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
        let back = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(back, alpha);
        // Both formats round-trip through the cache on disk.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let a = source(dir.path(), "a.png");
        let b = source(dir.path(), "b.png");
        let cache = ThumbnailCache::new(Some(root), 64);
        cache.store(
            cache.token(&a, Kind::Thumbnail).unwrap(),
            &opaque,
            [3000, 2000],
        );
        cache.store(
            cache.token(&b, Kind::Thumbnail).unwrap(),
            &alpha,
            [3000, 2000],
        );
        cache.flush();
        let (got, _) = cache
            .load(&cache.token(&b, Kind::Thumbnail).unwrap(), |_| true)
            .unwrap()
            .unwrap();
        assert_eq!(got, alpha);
        let (got, dims) = cache
            .load(&cache.token(&a, Kind::Thumbnail).unwrap(), |_| true)
            .unwrap()
            .unwrap();
        assert_eq!(dims, [3000, 2000]);
        assert_eq!(got.dimensions(), opaque.dimensions());
    }
    #[test]
    fn large_images_wait_for_the_writer_instead_of_dropping_older_ones() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = (0..7)
            .map(|n| source(dir.path(), &format!("{n}.png")))
            .collect();
        // ~15 MiB each: only four fit the pending buffer at once.
        let pixels = RgbaImage::from_pixel(2560, 1440, image::Rgba([40, 80, 120, 255]));
        // Plain `store` under a stalled writer pushes the oldest out.
        let cache = ThumbnailCache::new(Some(dir.path().join("dropping")), 512);
        let release = pause(&cache);
        for path in &paths {
            cache.store(
                cache.token(path, Kind::Proxy).unwrap(),
                &pixels,
                [5000, 2812],
            );
        }
        assert_eq!(cache.stats().skipped, 3);
        release.send(()).unwrap();
        cache.flush();
        assert_eq!(cache.stats().writes, 4);
        drop(cache);
        // `store_when_room` encodes in the producer: a burst far beyond four
        // raw images waits compactly behind a stalled writer and none is lost.
        let cache = ThumbnailCache::new(Some(dir.path().join("waiting")), 512);
        let burst: Vec<_> = (0..10)
            .map(|n| source(dir.path(), &format!("burst{n}.png")))
            .collect();
        let release = pause(&cache);
        let started = Instant::now();
        for path in &burst {
            cache.store_when_room(
                cache.token(path, Kind::Proxy).unwrap(),
                &pixels,
                [5000, 2812],
                Duration::from_secs(30),
            );
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        assert_eq!(cache.stats().skipped, 0);
        assert!(cache.core.pending.lock().unwrap().bytes < PENDING_BYTES / 4);
        release.send(()).unwrap();
        cache.flush();
        assert_eq!(cache.stats().writes, 10);
        assert_eq!(cache.stats().skipped, 0);
        let token = cache.token(&burst[7], Kind::Proxy).unwrap();
        let (stored, dimensions) = cache.load(&token, |_| true).unwrap().unwrap();
        assert_eq!([stored.width(), stored.height()], [2560, 1440]);
        assert_eq!(dimensions, [5000, 2812]);
        // A sealed (closing) cache never makes the producer wait.
        cache.seal();
        let started = Instant::now();
        cache.store_when_room(
            cache.token(&paths[0], Kind::Proxy).unwrap(),
            &pixels,
            [5000, 2812],
            Duration::from_secs(30),
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn stalled_writer_retains_a_complete_64_tile_page_and_flushes_on_close() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let paths: Vec<_> = (0..64)
            .map(|n| source(dir.path(), &format!("{n}.png")))
            .collect();
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let release = pause(&cache);
        let pixels = RgbaImage::from_pixel(512, 512, image::Rgba([17, 31, 90, 255]));
        for path in &paths {
            cache.store(
                cache.token(path, Kind::Thumbnail).unwrap(),
                &pixels,
                [800, 1200],
            );
        }
        assert!(cache.tx.as_ref().unwrap().is_full());
        assert_eq!(cache.stats().pending, 64);
        assert_eq!(cache.stats().writes, 0);
        assert_eq!(cache.stats().skipped, 0);
        assert_eq!(cache.core.pending.lock().unwrap().bytes, PENDING_BYTES);
        cache.seal();
        release.send(()).unwrap();
        cache.flush();
        assert_eq!(cache.stats().pending, 0);
        assert_eq!(cache.stats().writes, 64);
        assert_eq!(cache.stats().errors, 0);
        drop(cache);
        let cache = ThumbnailCache::new(Some(root), 64);
        for path in &paths {
            let (actual, dimensions) = cache
                .load(&cache.token(path, Kind::Thumbnail).unwrap(), |_| true)
                .unwrap()
                .unwrap();
            // Opaque tiles are stored as JPEG: near, not bit-exact.
            assert!(actual
                .as_raw()
                .iter()
                .zip(pixels.as_raw())
                .all(|(a, b)| a.abs_diff(*b) <= 4));
            assert_eq!(dimensions, [800, 1200]);
        }
        assert_eq!(cache.stats().hits, 64);
        assert_eq!(cache.stats().writes, 0);
    }
    #[test]
    fn retry_buffer_coalesces_duplicates_and_bounds_memory_and_entry_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), "a.png");
        // Tokens require an enabled root; the buffer itself needs no writer.
        let token_cache = ThumbnailCache::new(Some(dir.path().join("cache")), 64);
        let mut pending = PendingWrites::default();
        let pixels = RgbaImage::new(1024, 1024);
        for _ in 0..3 {
            assert_eq!(
                pending.insert(PendingWrite {
                    token: token_cache.token(&path, Kind::Preview).unwrap(),
                    pixels: Payload::Pixels(pixels.clone()),
                    dimensions: [800, 1200]
                }),
                0
            );
        }
        assert_eq!(pending.jobs.len(), 1);
        assert_eq!(pending.bytes, 4 * 1024 * 1024);
        let mut skipped = 0;
        for n in 0..30 {
            let path = source(dir.path(), &n.to_string());
            skipped += pending.insert(PendingWrite {
                token: token_cache.token(&path, Kind::Preview).unwrap(),
                pixels: Payload::Pixels(pixels.clone()),
                dimensions: [800, 1200],
            });
        }
        assert_eq!(pending.bytes, PENDING_BYTES);
        assert_eq!(pending.jobs.len(), 16);
        assert!(skipped > 0);
        while !pending.jobs.is_empty() {
            pending.remove(0);
        }
        for n in 0..PENDING_ENTRIES + 4 {
            let path = source(dir.path(), &n.to_string());
            pending.insert(PendingWrite {
                token: token_cache.token(&path, Kind::Thumbnail).unwrap(),
                pixels: Payload::Pixels(RgbaImage::new(1, 1)),
                dimensions: [1, 1],
            });
        }
        assert_eq!(pending.jobs.len(), PENDING_ENTRIES);
        assert_eq!(pending.bytes, PENDING_ENTRIES * 4);
    }
    #[test]
    fn clearing_a_stalled_backlog_cannot_repopulate_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), "source.png");
        let cache = Arc::new(ThumbnailCache::new(Some(dir.path().join("cache")), 64));
        let release = pause(&cache);
        cache.store(
            cache.token(&path, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        let clearing = cache.clone();
        let thread = std::thread::spawn(move || clearing.clear().unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        while cache.core.epoch.load(Ordering::Relaxed) == 0 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        release.send(()).unwrap();
        thread.join().unwrap();
        cache.flush();
        assert_eq!(cache.stats().pending, 0);
        assert_eq!(cache.stats().entries, 0);
        assert_eq!(cache.stats().writes, 0);
        assert_eq!(fs::read(path).unwrap(), b"source pixels");
    }
    #[test]
    fn transient_database_lock_retries_accepted_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let first = source(dir.path(), "first");
        let second = source(dir.path(), "second");
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        cache.store(
            cache.token(&first, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        let blocker = Connection::open(root.join(DATABASE)).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        cache.store(
            cache.token(&second, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            blocker.execute_batch("ROLLBACK").unwrap();
        });
        cache.flush();
        release.join().unwrap();
        assert_eq!(cache.stats().writes, 2);
        assert_eq!(cache.stats().errors, 0);
        assert_eq!(cache.stats().pending, 0);
    }
    #[test]
    fn permanent_cache_write_failures_are_reported_without_leaving_pending_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), "source.png");
        let root = dir.path().join("not-a-directory");
        fs::write(&root, b"preserve").unwrap();
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        cache.store(
            cache.token(&path, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        assert_eq!(cache.stats().errors, 1);
        assert_eq!(cache.stats().pending, 0);
        assert_eq!(cache.stats().writes, 0);
        assert_eq!(fs::read(root).unwrap(), b"preserve");
    }
    #[test]
    fn cache_reopens_with_exact_oriented_pixels_and_original_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), "photo.jpg");
        let root = dir.path().join("thumbnails");
        {
            let cache = ThumbnailCache::new(Some(root.clone()), 64);
            cache.store(
                cache.token(&path, Kind::Thumbnail).unwrap(),
                &pixels(),
                [800, 1200],
            );
            cache.flush();
            assert_eq!(cache.stats().writes, 1);
        }
        let cache = ThumbnailCache::new(Some(root), 64);
        let token = cache.token(&path, Kind::Thumbnail).unwrap();
        let (actual, dimensions) = cache.load(&token, |n| n == 8 * 12 * 4).unwrap().unwrap();
        assert_eq!(actual, pixels());
        assert_eq!(dimensions, [800, 1200]);
        assert_eq!(cache.stats().hits, 1);
        assert_ne!(token.key, cache.token(&path, Kind::Preview).unwrap().key);
    }
    #[test]
    fn changed_sources_and_stale_writes_cannot_supply_cached_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), "a.png");
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        let old = cache.token(&path, Kind::Thumbnail).unwrap();
        cache.store(
            cache.token(&path, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        fs::write(&path, b"changed source pixels and dimensions").unwrap();
        assert!(cache.load(&old, |_| true).unwrap().is_none());
        let fresh = cache.token(&path, Kind::Thumbnail).unwrap();
        assert_ne!(old.key, fresh.key);
        assert!(cache.load(&fresh, |_| true).unwrap().is_none());
        cache.store(old, &pixels(), [80, 120]);
        cache.flush();
        assert_eq!(cache.stats().writes, 1);
    }
    #[test]
    fn watched_folders_keep_their_own_shares() {
        let dir = tempfile::tempdir().unwrap();
        let watched = dir.path().join("watched");
        let other = dir.path().join("other");
        fs::create_dir_all(&watched).unwrap();
        fs::create_dir_all(&other).unwrap();
        let w: Vec<PathBuf> = (0..4).map(|i| source(&watched, &format!("w{i}"))).collect();
        let o: Vec<PathBuf> = (0..4).map(|i| source(&other, &format!("o{i}"))).collect();
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        let store = |path: &Path| {
            cache.store(
                cache.token(path, Kind::Thumbnail).unwrap(),
                &pixels(),
                [80, 120],
            );
            cache.flush();
        };
        let has = |path: &Path| cache.contains(&cache.token(path, Kind::Thumbnail).unwrap());
        // One entry's size decides the budgets.
        store(&o[0]);
        let size = cache.stats().bytes as usize;
        let share = |remove_oldest| Pool {
            name: pool_name(&watched),
            root: watched.clone(),
            subfolders: true,
            budget: size * 2 + size / 2,
            remove_oldest,
        };
        cache.set_pools(vec![share(false)]);
        cache.set_alert_percent(90);
        cache.core.budget.store(size * 2, Ordering::Relaxed);
        store(&w[0]);
        store(&w[1]);
        assert_eq!(cache.pool_usage(&watched), (size as u64 * 2, 2));
        // Browsing other folders removes their oldest, never the watched ones.
        for path in &o[1..] {
            store(path);
        }
        assert!(has(&w[0]) && has(&w[1]));
        assert!(!has(&o[0]) && !has(&o[1]));
        assert_eq!(cache.general_usage().1, 2);
        // A full share without removal keeps what it has and asks.
        assert!(cache.has_room_for(&w[2]));
        store(&w[2]);
        assert!(!has(&w[2]));
        assert!(!cache.has_room_for(&w[3]));
        assert_eq!(cache.refused(), 1);
        let alerts = cache.take_alerts();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].folder.as_deref(), Some(watched.as_path()));
        store(&w[3]);
        assert!(cache.take_alerts().is_empty(), "told once");
        // With removal the oldest of the share make room.
        cache.set_pools(vec![share(true)]);
        cache.flush();
        store(&w[2]);
        assert!(has(&w[2]) && !has(&w[0]));
        // No longer watched: its entries join the others (and their budget).
        cache.set_pools(Vec::new());
        cache.flush();
        assert_eq!(cache.pool_usage(&watched), (0, 0));
        assert!(cache.general_usage().1 <= 2);
    }
    #[test]
    fn an_entry_made_before_watching_moves_into_the_share() {
        let dir = tempfile::tempdir().unwrap();
        let watched = dir.path().join("watched");
        fs::create_dir_all(&watched).unwrap();
        let path = source(&watched, "a");
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        let token = cache.token(&path, Kind::Thumbnail).unwrap();
        cache.store(
            cache.token(&path, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        assert_eq!(cache.pool_usage(&watched).1, 0);
        cache.set_pools(vec![Pool::new(&watched, true, 64, false)]);
        cache.flush();
        cache.claim(&token);
        cache.flush();
        assert_eq!(cache.pool_usage(&watched).1, 1);
        assert_eq!(cache.general_usage().1, 0);
    }
    #[test]
    fn many_earlier_entries_all_move_into_the_share() {
        let dir = tempfile::tempdir().unwrap();
        let watched = dir.path().join("watched");
        fs::create_dir_all(&watched).unwrap();
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        let paths: Vec<PathBuf> = (0..50)
            .map(|i| source(&watched, &format!("p{i}")))
            .collect();
        for path in &paths {
            cache.store(
                cache.token(path, Kind::Thumbnail).unwrap(),
                &pixels(),
                [80, 120],
            );
        }
        cache.flush();
        cache.set_pools(vec![Pool::new(&watched, true, 64, false)]);
        cache.flush();
        // Asked in a burst, as a full check does: none may be dropped.
        for path in &paths {
            cache.claim(&cache.token(path, Kind::Thumbnail).unwrap());
        }
        cache.flush();
        assert_eq!(cache.pool_usage(&watched).1, 50);
        assert_eq!(cache.general_usage().1, 0);
    }
    #[test]
    fn a_cache_from_an_older_version_gets_the_share_column() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        fs::create_dir_all(&root).unwrap();
        {
            let c = Connection::open(root.join(DATABASE)).unwrap();
            c.execute_batch("CREATE TABLE thumbnails(key BLOB PRIMARY KEY, png BLOB NOT NULL, size INTEGER NOT NULL, source_width INTEGER NOT NULL, source_height INTEGER NOT NULL, used INTEGER NOT NULL); PRAGMA user_version=1;").unwrap();
        }
        let path = source(dir.path(), "a");
        let cache = ThumbnailCache::new(Some(root), 64);
        let token = cache.token(&path, Kind::Thumbnail).unwrap();
        cache.store(
            cache.token(&path, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        assert!(cache.contains(&token));
        assert_eq!(cache.general_usage().1, 1);
    }
    #[test]
    fn large_budgets_are_kept_and_low_disk_space_stops_writes() {
        let dir = tempfile::tempdir().unwrap();
        let a = source(dir.path(), "a");
        let cache = ThumbnailCache::new(Some(dir.path().join("proxies")), 8192);
        assert_eq!(cache.budget(), 8192 << 20);
        cache.configure(UNLIMITED_MB);
        assert_eq!(cache.budget() as usize, UNLIMITED_MB << 20);
        assert!(cache.has_room());
        // The disk reports less free space than the cache must leave.
        *cache.core.space.lock().unwrap() = Some((Instant::now(), Some(10 << 20)));
        cache.keep_free(1 << 30);
        assert!(!cache.space_ok() && !cache.has_room());
        cache.store(cache.token(&a, Kind::Proxy).unwrap(), &pixels(), [80, 120]);
        cache.flush();
        assert_eq!((cache.stats().entries, cache.stats().skipped), (0, 1));
        cache.keep_free(0);
        assert!(cache.has_room());
        cache.store(cache.token(&a, Kind::Proxy).unwrap(), &pixels(), [80, 120]);
        cache.flush();
        assert_eq!(cache.stats().entries, 1);
    }
    #[test]
    fn lru_budget_evicts_the_untouched_entry_and_zero_disables_disk_access() {
        let dir = tempfile::tempdir().unwrap();
        let a = source(dir.path(), "a");
        let b = source(dir.path(), "b");
        let c = source(dir.path(), "c");
        let cache = ThumbnailCache::new(Some(dir.path().join("thumbnails")), 64);
        cache.store(
            cache.token(&a, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        let size = cache.stats().bytes;
        cache
            .core
            .budget
            .store(size as usize * 2, Ordering::Relaxed);
        cache.store(
            cache.token(&b, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        assert!(cache
            .load(&cache.token(&a, Kind::Thumbnail).unwrap(), |_| true)
            .unwrap()
            .is_some());
        cache.flush();
        cache.store(
            cache.token(&c, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        assert_eq!(cache.stats().entries, 2);
        assert!(cache.stats().bytes <= size * 2);
        assert!(cache
            .load(&cache.token(&b, Kind::Thumbnail).unwrap(), |_| true)
            .unwrap()
            .is_none());
        assert!(cache
            .load(&cache.token(&a, Kind::Thumbnail).unwrap(), |_| true)
            .unwrap()
            .is_some());
        cache.configure(0);
        assert!(cache.token(&c, Kind::Thumbnail).is_none());
    }
    #[test]
    fn corrupt_cache_is_optional_and_clear_rebuilds_it_without_touching_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(DATABASE), b"damaged disposable database").unwrap();
        fs::write(root.join("keep.txt"), b"keep").unwrap();
        let path = source(dir.path(), "source.png");
        let cache = ThumbnailCache::new(Some(root.clone()), 64);
        let old = cache.token(&path, Kind::Thumbnail).unwrap();
        assert!(cache.load(&old, |_| true).unwrap().is_none());
        cache.clear().unwrap();
        cache.store(old, &pixels(), [80, 120]);
        cache.flush();
        assert_eq!(cache.stats().writes, 0);
        cache.store(
            cache.token(&path, Kind::Thumbnail).unwrap(),
            &pixels(),
            [80, 120],
        );
        cache.flush();
        assert!(cache
            .load(&cache.token(&path, Kind::Thumbnail).unwrap(), |_| true)
            .unwrap()
            .is_some());
        cache.clear().unwrap();
        assert_eq!(cache.stats().entries, 0);
        assert_eq!(fs::read(root.join("keep.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(path).unwrap(), b"source pixels");
    }
    #[test]
    #[ignore = "manual benchmark: cargo test --release bench_first_view -- --ignored --nocapture"]
    fn bench_first_view() {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path(), "photo.jpg");
        let root = dir.path().join("proxies");
        let mut seed = 1u32;
        // Photo-like: smooth shapes with mild sensor noise.
        let tile = RgbaImage::from_fn(PROXY_SIDE, PROXY_SIDE * 2 / 3, |x, y| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = (seed >> 29) as f32;
            let v = ((x as f32 / 90.).sin() * (y as f32 / 70.).cos() * 100. + 128. + n) as u8;
            image::Rgba([v, v / 2 + (x / 20) as u8, (y / 8) as u8, 255])
        });
        let cache = ThumbnailCache::new(Some(root), 1024);
        cache.store_when_room(
            cache.token(&path, Kind::Proxy).unwrap(),
            &tile,
            [6000, 4000],
            Duration::from_secs(5),
        );
        cache.flush();
        println!("stored first view: {} KiB", cache.stats().bytes / 1024);
        let token = cache.token(&path, Kind::Proxy).unwrap();
        for _ in 0..5 {
            let started = Instant::now();
            let blob = cache.core.read(&token).unwrap().0;
            let read = started.elapsed();
            let started = Instant::now();
            let (pixels, _) = cache.load(&token, |_| true).unwrap().unwrap();
            println!(
                "first view {}x{}: database read {:.1} ms ({} KiB), read + decode to RGBA {:.1} ms",
                pixels.width(),
                pixels.height(),
                read.as_secs_f64() * 1e3,
                blob.len() / 1024,
                started.elapsed().as_secs_f64() * 1e3
            );
        }
    }
}
