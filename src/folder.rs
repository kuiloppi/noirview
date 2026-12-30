//! Deliver filenames first; populate a persistent keyword index independently.
#[cfg(test)]
mod scale_bench;
use crate::{
    keyword_index::{self, CachedKeywords, Fingerprint, KeywordIndex},
    metadata,
    model::{self, Library},
};
use anyhow::Result;
#[cfg(test)]
use crossbeam_channel::unbounded;
use crossbeam_channel::{bounded, Receiver};
#[path = "folder_changes.rs"]
mod changes;
use changes::ChangeInbox;
pub(crate) use changes::{watch_ended, WatchAgain};
use notify::{
    event::{MetadataKind, ModifyKind},
    EventKind, RecursiveMode, Watcher,
};
#[cfg(test)]
use std::collections::BTreeSet;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const BATCH: usize = 64;
#[derive(Clone, Debug)]
pub struct Keywords {
    pub path: PathBuf,
    pub tags: crate::model::Tags,
    /// The image's own rating (`xmp:Rating`).
    pub rating: Option<i8>,
    /// Known to be of the file as it is now. Not so: the catalog's row, not
    /// yet compared with the file; its keywords are shown meanwhile, but its
    /// rating changes no mark.
    pub current: bool,
    pub revision: u64,
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub cached: usize,
    pub read: usize,
    pub failed: usize,
    /// Files still to be opened for their identity before any is read.
    pub unopened: usize,
    pub elapsed: Duration,
}
impl Progress {
    /// Told at the end of a pass: "Stop indexing" left images unread.
    pub fn stopped(&self) -> bool {
        self.done < self.total
    }
}
#[derive(Debug)]
pub struct FileSnapshot {
    /// The folder's images, each path once, indexed on this worker.
    pub files: model::Files,
}
impl FileSnapshot {
    /// Shares the worker's list (no copy).
    fn new(files: &model::Files) -> Self {
        Self {
            files: files.clone(),
        }
    }
}
/// The note on skipped unreadable entries when their number changed since
/// the last scan of the folder (none for none).
fn skip_change(previous: &mut usize, scanned: &model::Scanned) -> Option<String> {
    if scanned.skipped == *previous {
        return None;
    }
    *previous = scanned.skipped;
    scanned.skip_note()
}
#[derive(Debug)]
pub enum Update {
    Identities(Arc<crate::identity::Snapshot>),
    Files(FileSnapshot),
    ImagesChanged(Vec<PathBuf>),
    ImagesChangedAll,
    Keywords(Vec<Keywords>),
    Progress(Progress),
    Complete(Progress),
    Warning(String),
    Error(String),
    /// The open folder was removed or renamed (moved to the Recycle Bin, too).
    FolderGone(PathBuf),
    /// It is there again (a disk slow to wake, a rename undone).
    FolderBack(PathBuf),
    /// A line for the diagnostic log (why the folder was listed or read again).
    Diagnostic(String),
}
#[derive(Default)]
struct RevisionState {
    paths: HashMap<PathBuf, u64>,
    generation: u64,
    serial: u64,
    /// Images taken off the open list by a move or a delete, before the
    /// folder was seen to change.
    dropped: HashSet<PathBuf>,
    /// Images put on it by a restore, in the same way.
    joined: HashSet<PathBuf>,
}
#[derive(Clone, Default)]
struct Revisions(Arc<Mutex<RevisionState>>);
impl Revisions {
    fn snapshot(&self, path: &Path) -> (u64, u64) {
        let state = self.0.lock().unwrap();
        (*state.paths.get(path).unwrap_or(&0), state.generation)
    }
    fn bump(&self, path: &Path) {
        let mut state = self.0.lock().unwrap();
        state.serial += 1;
        *state.paths.entry(path.to_path_buf()).or_default() += 1;
    }
    fn external(&self, path: &Path) {
        let mut state = self.0.lock().unwrap();
        state.serial += 1;
        *state.paths.entry(path.to_path_buf()).or_default() += 2;
    }
    fn reconcile(&self) {
        let mut state = self.0.lock().unwrap();
        state.generation += 1;
        state.serial += 1;
        state.paths.retain(|_, v| !v.is_multiple_of(2));
    }
    /// What the open list had taken off and put on (asked once).
    fn told(&self) -> (HashSet<PathBuf>, HashSet<PathBuf>) {
        let mut state = self.0.lock().unwrap();
        let state = &mut *state;
        (
            std::mem::take(&mut state.dropped),
            std::mem::take(&mut state.joined),
        )
    }
    fn accepts(&self, item: &Keywords) -> bool {
        let now = self.snapshot(&item.path);
        now.0.is_multiple_of(2) && now == (item.revision, item.generation)
    }
}
/// How many updates wait for the window at most, before the reader does.
const UNTOLD: usize = 8;
pub struct FolderLoader {
    rx: Receiver<Update>,
    changes: Option<Arc<ChangeInbox>>,
    epoch: Arc<AtomicU64>,
    revisions: Revisions,
    /// Images being written (how many writes each has queued).
    writing: std::cell::RefCell<HashMap<PathBuf, usize>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// The image shown as the next list opens (`showing`).
    shown: Option<PathBuf>,
}
impl FolderLoader {
    pub fn identity_serial(&self) -> u64 {
        self.revisions.0.lock().unwrap().serial
    }
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (_, rx) = bounded(1);
        Self {
            rx,
            changes: None,
            epoch: Arc::new(AtomicU64::new(0)),
            revisions: Revisions::default(),
            writing: Default::default(),
            wake: Arc::new(wake),
            shown: None,
        }
    }
    /// The next list opens at `image`: it is in the list from the beginning,
    /// also when it came to the folder after the folder was last open.
    pub fn showing(&mut self, image: Option<PathBuf>) -> &mut Self {
        self.shown = image;
        self
    }
    pub fn start(
        &mut self,
        folder: PathBuf,
        recursive: bool,
        database: Option<PathBuf>,
        force: bool,
    ) {
        self.start_roots(
            vec![(folder, recursive)],
            database,
            force,
            metadata::read_all,
        );
    }
    /// Several folders (each with or without its subfolders) as one list:
    /// the watched folders opened as a library. A folder that cannot be
    /// read is left out with a note.
    pub fn start_library(
        &mut self,
        roots: Vec<(PathBuf, bool)>,
        database: Option<PathBuf>,
        force: bool,
    ) {
        self.start_roots(roots, database, force, metadata::read_all);
    }
    #[cfg(test)]
    fn start_reader(
        &mut self,
        folder: PathBuf,
        recursive: bool,
        database: Option<PathBuf>,
        force: bool,
        read: impl FnMut(&Path) -> Result<BTreeSet<String>> + Send + 'static,
    ) {
        self.start_roots(vec![(folder, recursive)], database, force, read);
    }
    fn start_roots<F: Into<metadata::Found>>(
        &mut self,
        roots: Vec<(PathBuf, bool)>,
        database: Option<PathBuf>,
        force: bool,
        read: impl FnMut(&Path) -> Result<F> + Send + 'static,
    ) {
        self.cancel();
        let shown = self.shown.take();
        let token = self.epoch.load(Ordering::Relaxed);
        let epoch = self.epoch.clone();
        let (tx, rx) = bounded(UNTOLD);
        self.rx = rx;
        self.revisions = Revisions::default();
        // Writes under way go on: their images are read once they end.
        for path in self.writing.borrow().keys() {
            self.revisions.bump(path);
        }
        let revisions = self.revisions.clone();
        let wake = self.wake.clone();
        let changes = Arc::new(ChangeInbox::new(revisions.clone(), wake.clone()));
        self.changes = Some(changes.clone());
        std::thread::spawn(move || {
            let current = || epoch.load(Ordering::Relaxed) == token;
            let send = |update| {
                if !current() {
                    return false;
                }
                // How far it is can be left untold: it takes no room from the
                // rest when the window has not looked at the ones before.
                let room = tx.len() < UNTOLD / 2;
                let ok = match update {
                    Update::Progress(_) if !room => true,
                    update => tx.send(update).is_ok(),
                };
                wake();
                ok
            };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_roots(
                    roots, shown, database, force, &send, &current, &revisions, changes, read,
                )
            }));
            if outcome.is_err() {
                send(Update::Error("Keyword indexing stopped unexpectedly. The images can still be browsed; rebuild the index to retry.".into()));
            }
        });
    }
    pub fn cancel(&mut self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
        let (_, rx) = bounded(1);
        self.rx = rx;
        if let Some(changes) = self.changes.take() {
            changes.stop();
        }
    }
    /// Reads no more keywords until a folder is opened again. Images that
    /// come and go are still told of.
    pub fn stop_reading(&self) {
        if let Some(changes) = &self.changes {
            changes.stop_reading();
        }
    }
    pub fn try_recv(&self) -> Result<Update, crossbeam_channel::TryRecvError> {
        self.changes
            .as_ref()
            .and_then(|c| c.take_pixels())
            .map(Ok)
            .unwrap_or_else(|| self.rx.try_recv())
    }
    pub fn next_wake(&self) -> Option<Duration> {
        if !self.rx.is_empty() {
            Some(Duration::ZERO)
        } else {
            self.changes.as_ref().and_then(|c| c.pixel_delay())
        }
    }
    /// What is read of `path` counts again once every write begun has
    /// finished, whichever folder is open then.
    pub fn begin_write(&self, path: &Path) {
        let mut writing = self.writing.borrow_mut();
        let writes = writing.entry(path.to_path_buf()).or_default();
        *writes += 1;
        if *writes == 1 {
            self.revisions.bump(path);
        }
    }
    pub fn finish_write(&self, path: &Path) {
        {
            let mut writing = self.writing.borrow_mut();
            match writing.get_mut(path) {
                Some(writes) if *writes > 1 => {
                    *writes -= 1;
                    return;
                }
                Some(_) => writing.remove(path),
                None => return,
            };
        }
        self.revisions.bump(path);
        if let Some(changes) = &self.changes {
            changes.internal(path.to_path_buf());
        }
    }
    /// Those of `paths` in the open list are read again.
    pub fn look_again(&self, paths: Vec<PathBuf>) {
        if let Some(changes) = &self.changes {
            for path in paths {
                changes.internal(path);
            }
        }
    }
    /// `paths` left the open list ahead of the folder's own notice: one
    /// that is back by then (a move undone at once) is listed again.
    pub fn dropped(&self, paths: &[PathBuf]) {
        let mut state = self.revisions.0.lock().unwrap();
        state.dropped.extend(paths.iter().cloned());
    }
    /// `paths` were put on the open list ahead of the folder's own notice:
    /// one that is gone by then (deleted again at once) leaves it.
    pub fn joined(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.revisions.0.lock().unwrap().joined.extend(paths);
        if let Some(changes) = &self.changes {
            changes.look();
        }
    }
    pub fn accepts(&self, item: &Keywords) -> bool {
        self.revisions.accepts(item)
    }
}
impl Drop for FolderLoader {
    fn drop(&mut self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
        if let Some(changes) = &self.changes {
            changes.stop();
        }
    }
}

/// Whole-tree listings after the first, by folder (tests: changes handled
/// one by one).
#[cfg(test)]
pub(crate) static TREE_SCANS: Mutex<Option<HashMap<PathBuf, usize>>> = Mutex::new(None);
#[cfg(test)]
thread_local! {
    /// The test on this thread records the changes itself: the system's own
    /// notices, whenever they come, are left out.
    static TOLD_BY_HAND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// How often an idle folder pass checks that the folder still exists.
const FOLDER_CHECK: Duration = Duration::from_secs(2);
/// A file changed this recently may still be being written (an image being
/// saved by another program): a failed read is tried again before it
/// counts as unreadable.
const YOUNG: Duration = Duration::from_secs(30);
const RETRY_AFTER: Duration = Duration::from_secs(3);
const RETRIES: u32 = 5;
/// Reads to try again: path and when.
#[derive(Default)]
struct Retries {
    due: Vec<(PathBuf, Instant)>,
    tried: HashMap<PathBuf, u32>,
}
impl Retries {
    /// Whether a failed read of `path` is tried again later: it was just
    /// reported by the folder watcher (`noticed`), or written or created in
    /// the last moments (a copy keeps the original modification time, its
    /// creation time is new).
    fn again(&mut self, path: &Path, noticed: bool) -> bool {
        let recent = |t: std::io::Result<std::time::SystemTime>| {
            t.ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < YOUNG)
        };
        let young = noticed
            || std::fs::metadata(path).is_ok_and(|m| recent(m.modified()) || recent(m.created()));
        let tried = self.tried.entry(path.to_path_buf()).or_insert(0);
        if !young || *tried >= RETRIES {
            self.tried.remove(path);
            return false;
        }
        *tried += 1;
        if !self.due.iter().any(|(p, _)| p == path) {
            self.due
                .push((path.to_path_buf(), Instant::now() + RETRY_AFTER));
        }
        true
    }
    fn done(&mut self, path: &Path) {
        self.tried.remove(path);
    }
    /// The reads due now.
    fn take_due(&mut self) -> Vec<PathBuf> {
        let now = Instant::now();
        let mut due = Vec::new();
        self.due.retain(|(p, at)| {
            if *at <= now {
                due.push(p.clone());
                false
            } else {
                true
            }
        });
        due
    }
    fn next(&self) -> Option<Duration> {
        let now = Instant::now();
        self.due
            .iter()
            .map(|(_, at)| at.saturating_duration_since(now))
            .min()
    }
}
fn relevant(event: &notify::Event) -> bool {
    if event.need_rescan() {
        return true;
    }
    if event.kind.is_access()
        || matches!(
            event.kind,
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime))
        )
    {
        return false;
    }
    if matches!(
        event.kind,
        EventKind::Create(notify::event::CreateKind::Folder)
            | EventKind::Remove(notify::event::RemoveKind::Folder)
            | EventKind::Modify(ModifyKind::Name(_))
    ) {
        return true;
    }
    // Created, removed and renamed entries can change the file list (a folder
    // moved in may have a dot in its name). Ignore our own SQLite, backup,
    // log and staging files when only those are involved.
    let structural = !matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
    );
    event.paths.is_empty()
        || event.paths.iter().any(|p| {
            model::supported(p)
                || p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case("xmp"))
                || p.extension().is_none()
                || p.is_dir()
                || (structural && !own_file(p))
        })
}
/// Files NoirView itself writes next to images or in its data folder.
fn own_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    name.starts_with(".tmp")
        || [
            ".sqlite3",
            ".sqlite3-wal",
            ".sqlite3-shm",
            ".sqlite3-journal",
            ".json",
            ".log",
            ".tmp",
            ".bak",
            ".lock",
        ]
        .iter()
        .any(|end| name.ends_with(end))
}
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn run(
    folder: PathBuf,
    recursive: bool,
    database: Option<PathBuf>,
    force: bool,
    send: &impl Fn(Update) -> bool,
    current: &impl Fn() -> bool,
    revisions: &Revisions,
    changes: Arc<ChangeInbox>,
    read: impl FnMut(&Path) -> Result<BTreeSet<String>>,
) {
    run_roots(
        vec![(folder, recursive)],
        None,
        database,
        force,
        send,
        current,
        revisions,
        changes,
        read,
    )
}
/// The images of several folders as one list (`scan` of each, in turn;
/// a path met twice once). One folder: its error as is. Several: a
/// folder that cannot be read is left out, with a note.
fn scan_roots(roots: &[(PathBuf, bool)]) -> Result<(model::Scanned, Vec<String>)> {
    if let [(folder, recursive)] = roots {
        return Ok((model::scan(folder, *recursive)?, vec![]));
    }
    let mut all = model::Scanned::default();
    let mut notes = vec![];
    let mut seen = HashSet::new();
    for (folder, recursive) in roots {
        match model::scan(folder, *recursive) {
            Ok(scanned) => {
                all.paths
                    .extend(scanned.paths.into_iter().filter(|p| seen.insert(p.clone())));
                all.listed.extend(scanned.listed);
                all.created.extend(scanned.created);
                all.skipped += scanned.skipped;
                if all.first_skipped.is_none() {
                    all.first_skipped = scanned.first_skipped;
                }
            }
            Err(e) => notes.push(format!(
                "Watched folder left out (not available): {} ({e:#})",
                model::shown_path(folder)
            )),
        }
    }
    Ok((all, notes))
}
/// The images of `files` in `folder` (its subfolders too where chosen):
/// each watched folder's catalog rows are kept with its own images only.
fn in_root(files: &[PathBuf], folder: &Path, recursive: bool) -> Vec<PathBuf> {
    files
        .iter()
        .filter(|p| p.starts_with(folder) && (recursive || p.parent() == Some(folder)))
        .cloned()
        .collect()
}
/// Whether `path` belongs to one of `roots` (its subfolders too where
/// chosen).
/// Compared as Windows does (case-insensitive, without `\\?\`): a path
/// from the move history has the prefix.
pub fn in_roots(roots: &[(PathBuf, bool)], path: &Path) -> bool {
    use crate::model::path_under;
    roots.iter().any(|(folder, recursive)| {
        path_under(path, folder)
            && (*recursive
                || path
                    .parent()
                    .is_some_and(|p| path_under(p, folder) && path_under(folder, p)))
    })
}
#[allow(clippy::too_many_arguments)]
fn run_roots<F: Into<metadata::Found>>(
    roots: Vec<(PathBuf, bool)>,
    image: Option<PathBuf>,
    database: Option<PathBuf>,
    force: bool,
    send: &impl Fn(Update) -> bool,
    current: &impl Fn() -> bool,
    revisions: &Revisions,
    changes: Arc<ChangeInbox>,
    mut read: impl FnMut(&Path) -> Result<F>,
) {
    let Some((folder, recursive)) = roots.first().cloned() else {
        return;
    };
    let library = roots.len() > 1;
    let mut there: Vec<_> = roots.iter().map(|(f, _)| f.is_dir()).collect();
    #[cfg(test)]
    let told_by_hand = TOLD_BY_HAND.get();
    let folders: Vec<PathBuf> = roots.iter().map(|(f, _)| f.clone()).collect();
    // The watching of those there, and what of it could not be begun.
    let watch = || {
        let (notifications, watched) = (changes.clone(), folders.clone());
        let mut watcher = notify::recommended_watcher(move |event| {
            #[cfg(test)]
            if told_by_hand {
                return;
            }
            let event = model::plain_event(event, &watched);
            if changes::watch_ended(&event, &watched) {
                notifications.watch_ended();
            }
            notifications.record(event)
        })?;
        let mut failed = None;
        for (folder, recursive) in roots.iter().filter(|(f, _)| f.is_dir()) {
            let mode = if *recursive {
                RecursiveMode::Recursive
            } else {
                RecursiveMode::NonRecursive
            };
            if let Err(e) = watcher.watch(&model::long_path(folder), mode) {
                failed.get_or_insert(e);
            }
        }
        Ok((watcher, failed))
    };
    let mut watch_again = WatchAgain::default();
    let mut unwatched = String::new();
    // Told of once.
    let mut told = |e: notify::Error| {
        let warning = format!("Live keyword updates unavailable: {e}");
        if warning != unwatched {
            unwatched = warning.clone();
            send(Update::Warning(warning));
        }
    };
    let mut _watcher = match watch() {
        Ok((watcher, failed)) => {
            if let Some(e) = failed {
                told(e);
                watch_again.ended();
            }
            Some(watcher)
        }
        Err(e) => {
            told(e);
            None
        }
    };
    let mut index = database.and_then(|p| match KeywordIndex::open(&p) {
        Ok(i) => Some(i),
        Err(e) => {
            send(Update::Warning(format!("Keyword cache unavailable: {e:#}")));
            None
        }
    });
    // The catalog's list of the folder is shown first: listing a large
    // folder on a slow disk takes long. The listing below then adds and
    // removes what changed while NoirView was closed.
    let mut shown = None;
    // A folder removed while NoirView was closed shows nothing of the
    // catalog's: the listing reports it.
    if let Some(db) = index
        .as_ref()
        .filter(|_| !force && roots.iter().any(|(f, _)| f.is_dir()))
    {
        let mut seen = HashSet::new();
        let known = roots
            .iter()
            .filter(|(f, _)| f.is_dir())
            .map(|(f, r)| db.known_paths(f, *r))
            .collect::<Result<Vec<_>>>()
            .map(|lists| {
                lists
                    .into_iter()
                    .flatten()
                    .filter(|p| seen.insert(p.clone()))
                    .collect::<Vec<_>>()
            });
        if let Ok(mut known) = known {
            if !known.is_empty() {
                // The image opened can be newer than the catalog's list:
                // without it there, another one would be shown.
                known.extend(image.filter(|image| {
                    in_roots(&roots, image)
                        && model::supported(image)
                        && !seen.contains(image)
                        && image.is_file()
                }));
                let known: model::Files = known.into();
                if !current() || !send(Update::Files(FileSnapshot::new(&known))) {
                    return;
                }
                shown = Some(known);
            }
        }
    }
    let mut skipped = 0;
    // Fingerprints from the first listing: the initial pass checks the cache
    // against them without asking the file system for each file again.
    let (files, mut listed, created, skip_note) = match scan_roots(&roots) {
        Ok((scanned, notes)) => {
            for note in notes {
                send(Update::Warning(note));
            }
            let note = skip_change(&mut skipped, &scanned);
            (scanned.paths, scanned.listed, scanned.created, note)
        }
        Err(e) => {
            // The catalog's list was shown: it goes too.
            if shown.is_some() {
                send(Update::Files(FileSnapshot::new(&model::Files::default())));
            }
            let missing = |path: &Path| {
                std::fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            };
            send(Update::Error(if missing(&folder) {
                format!(
                    "This image or folder was not found:\n{}\n\nIt has been moved, renamed or deleted, or its drive is not connected.",
                    folder.display()
                )
            } else {
                format!("{e:#}")
            }));
            return;
        }
    };
    // One list, shared with the UI: edits here copy it first.
    let mut files: model::Files = files.into();
    // Sent unless the catalog's list already showed exactly these images.
    let same = shown
        .is_some_and(|known| known.len() == files.len() && files.iter().all(|p| known.contains(p)));
    if !current() || (!same && !send(Update::Files(FileSnapshot::new(&files)))) {
        return;
    }
    // Unreadable entries were skipped: said once, again only when their
    // number changes.
    if let Some(note) = skip_note {
        send(Update::Warning(note));
    }
    let mut cached = HashMap::new();
    if let Some(db) = &mut index {
        let result = (|| -> Result<_> {
            let mut rows = HashMap::new();
            for (folder, recursive) in &roots {
                if !folder.is_dir() {
                    continue;
                }
                if force {
                    db.clear(folder, *recursive)?;
                }
                // Every listed image gets its catalog row now; rows of files
                // that are gone are dropped.
                db.reconcile(
                    folder,
                    *recursive,
                    &in_root(&files, folder, *recursive),
                    &listed,
                    &created,
                )?;
                rows.extend(db.load_any(folder, *recursive)?);
            }
            Ok(rows)
        })();
        match result {
            Ok(rows) => cached = rows,
            Err(e) => {
                send(Update::Warning(format!(
                    "Keyword cache could not be read: {e:#}"
                )));
                index = None;
            }
        }
    }
    // A warm cache is shown immediately, before filesystem validation begins.
    for batch in files.chunks(BATCH) {
        let entries = batch
            .iter()
            .filter_map(|p| {
                let (revision, generation) = revisions.snapshot(p);
                if revision != 0 || generation != 0 {
                    return None;
                }
                cached.get(&keyword_index::key(p)).map(|row| Keywords {
                    path: p.clone(),
                    tags: row.tags.clone(),
                    rating: row.rating,
                    current: keyword_index::listed_current(listed.get(p), Some(row)),
                    revision,
                    generation,
                })
            })
            .collect::<Vec<_>>();
        if !entries.is_empty() && !send(Update::Keywords(entries)) {
            return;
        }
    }
    // Identities: remembered ones are used while the file is unchanged by
    // size, modification and creation time; the rest are captured and kept.
    let mut identities = Identities {
        observed: index
            .as_ref()
            .and_then(|db| {
                let mut all = HashMap::new();
                for (folder, recursive) in &roots {
                    if folder.is_dir() {
                        all.extend(
                            db.remembered_identities(folder, *recursive, &listed, &created)
                                .ok()?,
                        );
                    }
                }
                Some(all)
            })
            .unwrap_or_default(),
        ..Default::default()
    };
    identities.ask(&|_| false, &files, revisions);
    let mut work = IndexWork::default();
    for path in &files {
        work.schedule(path.clone(), force, false);
    }
    let mut progress = Progress {
        total: work.pending.len(),
        ..Default::default()
    };
    let mut started = Instant::now();
    let mut last = started;
    let mut entries = Vec::new();
    let mut writes = Vec::new();
    let mut indexing = true;
    let mut retries = Retries::default();
    if !send(Update::Progress(progress)) {
        return;
    }
    while current() {
        if changes.take_watch_ended() {
            watch_again.ended();
        }
        if watch_again.take_due() {
            let away = (folders.iter().zip(&there)).any(|(f, there)| *there && !f.is_dir());
            match if away { None } else { Some(watch()) } {
                Some(Ok((watcher, None))) => {
                    _watcher = Some(watcher);
                    watch_again.begun();
                    // What happened meanwhile.
                    changes
                        .record(Ok(notify::Event::new(EventKind::Other)
                            .set_flag(notify::event::Flag::Rescan)));
                }
                Some(Ok((_, Some(e))) | Err(e)) => {
                    told(e);
                    watch_again.ended();
                }
                None => watch_again.ended(),
            }
        }
        // Images still being written when they were read: again now.
        let due = retries.take_due();
        if !due.is_empty() {
            if !indexing {
                progress = Progress::default();
                started = Instant::now();
                last = started;
                indexing = true;
            }
            for path in due {
                work.schedule(path, true, true);
                progress.total += 1;
            }
        }
        if changes.delay().is_some_and(|d| d.is_zero()) {
            // Notifications are collected even inside a blocked reader. Reconcile
            // here between reads; new/dirty paths take priority over the initial pass.
            let incoming = changes.take();
            if let Some(reason) = &incoming.reason {
                send(Update::Diagnostic(format!(
                    "{reason} ({} changed, {} appeared or left)",
                    incoming.dirty.len(),
                    incoming.members.len()
                )));
            }
            if let Some(warning) = incoming.warning {
                if !send(Update::Warning(warning)) {
                    return;
                }
            }
            if !indexing {
                progress = Progress::default();
                started = Instant::now();
                last = started;
                indexing = true;
            }
            let before = work.pending.len();
            let identity_dirty =
                incoming.rescan || incoming.refresh_all || !incoming.dirty.is_empty();
            // Only changed files are opened again for their identity (new
            // files have none yet); a lost-event refresh opens every file.
            let refresh_all = incoming.refresh_all;
            if refresh_all {
                // The first listing is older than what was lost.
                listed.clear();
            }
            let changed: HashSet<PathBuf> = incoming.dirty.iter().cloned().collect();
            // Images that appeared or disappeared, one by one: no listing.
            // With them those the open list took off or put on by itself.
            let (dropped, joined) = revisions.told();
            let looked: HashSet<&PathBuf> = (incoming.members.iter())
                .chain(&dropped)
                .chain(&joined)
                .collect();
            if !incoming.rescan && !looked.is_empty() {
                let mut removed = HashSet::new();
                let mut new = Vec::new();
                let mut returned = false;
                for path in looked {
                    let in_scope = in_roots(&roots, path);
                    let present = in_scope
                        && model::supported(path)
                        && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
                        && model::is_name(path);
                    let back = dropped.contains(path) && present && files.contains(path);
                    returned |= back;
                    if present && (back || !files.contains(path)) && !new.contains(path) {
                        work.changed(path.clone());
                        new.push(path.clone());
                    } else if !present && (files.contains(path) || joined.contains(path)) {
                        cached.remove(&keyword_index::key(path));
                        if let Some(db) = &index {
                            let _ = db.remove(&folder, recursive, path);
                        }
                        removed.insert(path.clone());
                    }
                }
                let added = files.extend(new) > 0 || returned;
                if !removed.is_empty() {
                    files.retain(|p| !removed.contains(p));
                }
                if (added || !removed.is_empty()) && !send(Update::Files(FileSnapshot::new(&files)))
                {
                    return;
                }
            }
            if incoming.rescan {
                #[cfg(test)]
                {
                    *TREE_SCANS
                        .lock()
                        .unwrap()
                        .get_or_insert_with(HashMap::new)
                        .entry(folder.clone())
                        .or_default() += 1;
                }
                if library && matches!(roots_changed(&roots, &mut there, send), RootsChanged::Back)
                {
                    return;
                }
                match scan_roots(&roots) {
                    Ok((scanned, _)) => {
                        if let Some(note) = skip_change(&mut skipped, &scanned) {
                            send(Update::Warning(note));
                        }
                        let next = scanned.paths.clone();
                        let mut returned = false;
                        if !joined.is_empty() {
                            let listed: HashSet<_> = next.iter().collect();
                            returned = joined.iter().any(|p| !listed.contains(p));
                        }
                        for path in &next {
                            if dropped.contains(path) && files.contains(path) {
                                work.changed(path.clone());
                                returned = true;
                            }
                        }
                        if returned || next.as_slice() != &files[..] {
                            let valid: HashSet<_> =
                                next.iter().map(|p| keyword_index::key(p)).collect();
                            cached.retain(|p, _| valid.contains(p));
                            for path in &next {
                                if !files.contains(path) {
                                    work.changed(path.clone());
                                }
                            }
                            files = next.into();
                            if !send(Update::Files(FileSnapshot::new(&files))) {
                                return;
                            }
                            if let Some(db) = &mut index {
                                for (folder, recursive) in roots.iter().filter(|(f, _)| f.is_dir())
                                {
                                    if let Err(e) = db.reconcile(
                                        folder,
                                        *recursive,
                                        &in_root(&files, folder, *recursive),
                                        &scanned.listed,
                                        &scanned.created,
                                    ) {
                                        send(Update::Warning(format!(
                                            "Keyword index cleanup: {e:#}"
                                        )));
                                    }
                                }
                            }
                        }
                        // Made after what was lost: each file is checked
                        // against it, without asking the file system again.
                        if refresh_all {
                            listed = scanned.listed;
                        }
                    }
                    Err(_) if !library && !folder.exists() => {
                        send(Update::FolderGone(folder.clone()));
                        return wait_for_return(&folder, &changes, current, send);
                    }
                    Err(e) => {
                        // Looked at the next time.
                        let mut state = revisions.0.lock().unwrap();
                        state.dropped.extend(dropped);
                        state.joined.extend(joined);
                        drop(state);
                        send(Update::Warning(format!("Folder refresh: {e:#}")));
                    }
                }
            }
            // After lost notifications every file is checked: only those
            // whose size or modification time differ from what was read
            // before are read again. (An edit that keeps both is noticed
            // when the keyword index is rebuilt.) Changed paths are read.
            if incoming.refresh_all {
                for path in &files {
                    work.check(path.clone());
                }
            }
            for path in incoming.dirty {
                if files.contains(&path) {
                    work.changed(path);
                }
            }
            progress.total += work.pending.len().saturating_sub(before);
            if identity_dirty {
                identities.ask(
                    &|path| refresh_all || changed.contains(path),
                    &files,
                    revisions,
                );
            }
            if !send(Update::Progress(progress)) {
                return;
            }
        }
        if changes.reading_stopped() {
            work = IndexWork::default();
            retries = Retries::default();
            identities.queue.clear();
            identities.wanted = None;
        }
        // Before the keywords: a moved image's marks go with its identity.
        // One file at a time, so that images that come and go are shown while
        // a large folder's files are opened for the first time.
        if identities.wanted.is_some() {
            if !identities.step(&files, revisions, send) {
                return;
            }
            if progress.done == 0 {
                started = Instant::now();
            }
            progress.unopened = identities.queue.len();
            if last.elapsed() >= Duration::from_millis(100) {
                if !send(Update::Progress(progress)) {
                    return;
                }
                last = Instant::now();
            }
            continue;
        }
        if let Some((path, check)) = work.pop() {
            if files.contains(&path) {
                // Only checks (not forced reads) use the listing: the first
                // one's, or after lost notifications the one made then.
                let listed = listed.remove(&path).filter(|_| !check.force);
                if let Some(item) = index_one(
                    &path,
                    listed.as_ref(),
                    check,
                    index.as_ref(),
                    &mut cached,
                    &mut writes,
                    current,
                    revisions,
                    &mut read,
                    &mut progress,
                    &mut retries,
                ) {
                    entries.push(item);
                }
            }
            progress.done += 1;
            progress.elapsed = started.elapsed();
            if progress.done.is_multiple_of(BATCH) || last.elapsed() >= Duration::from_millis(100) {
                flush(&mut index, &folder, recursive, &mut writes, send);
                if !entries.is_empty() && !send(Update::Keywords(std::mem::take(&mut entries))) {
                    return;
                }
                if !send(Update::Progress(progress)) {
                    return;
                }
                last = Instant::now();
            }
            continue;
        }
        if !current() {
            return;
        }
        if let Some(delay) = changes.delay() {
            let _ = changes.signal.recv_timeout(delay);
            continue;
        }
        if indexing {
            flush(&mut index, &folder, recursive, &mut writes, send);
            // The pass is over: the gathered rows go to disk in one write,
            // then this pass's identities (their file state is now current).
            if let Some(Err(e)) = index.as_ref().map(|index| finish(index, current)) {
                send(Update::Warning(format!(
                    "Keyword index could not be saved: {e:#}"
                )));
            }
            remember(&index, &std::mem::take(&mut identities.captured));
            if !entries.is_empty() && !send(Update::Keywords(std::mem::take(&mut entries))) {
                return;
            }
            progress.elapsed = started.elapsed();
            if !send(Update::Complete(progress)) || !current() {
                return;
            }
            indexing = false;
        }
        // A folder moved to the Recycle Bin keeps its watch and reports
        // nothing: its absence is checked while waiting.
        let wait = (retries.next().into_iter().chain(watch_again.delay()))
            .fold(FOLDER_CHECK, Duration::min);
        match changes.signal.recv_timeout(wait) {
            Ok(_) => {}
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if !library && !folder.exists() {
                    send(Update::FolderGone(folder.clone()));
                    return wait_for_return(&folder, &changes, current, send);
                }
                if library {
                    match roots_changed(&roots, &mut there, send) {
                        RootsChanged::Back => return,
                        RootsChanged::Gone => {
                            changes.list_again("list again: a folder is gone".into())
                        }
                        RootsChanged::No => {}
                    }
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
        }
    }
}
enum RootsChanged {
    No,
    /// Its images leave the list.
    Gone,
    /// It is watched again by a new listing.
    Back,
}
/// Whether one of several open folders went away or is there again since the
/// last look (`there`), which is told of.
fn roots_changed(
    roots: &[(PathBuf, bool)],
    there: &mut [bool],
    send: &impl Fn(Update) -> bool,
) -> RootsChanged {
    let mut change = RootsChanged::No;
    for ((folder, _), there) in roots.iter().zip(there) {
        let before = std::mem::replace(there, folder.is_dir());
        if *there && !before {
            send(Update::FolderBack(folder.clone()));
            return RootsChanged::Back;
        }
        if before && !*there {
            send(Update::Warning(format!(
                "Watched folder not available: {}",
                model::shown_path(folder)
            )));
            change = RootsChanged::Gone;
        }
    }
    change
}
/// Tells when the open folder that went away is there again.
fn wait_for_return(
    folder: &Path,
    changes: &ChangeInbox,
    current: &impl Fn() -> bool,
    send: &impl Fn(Update) -> bool,
) {
    while current() {
        if folder.is_dir() {
            send(Update::FolderBack(folder.to_path_buf()));
            return;
        }
        if let Err(crossbeam_channel::RecvTimeoutError::Disconnected) =
            changes.signal.recv_timeout(FOLDER_CHECK)
        {
            return;
        }
    }
}
/// Keep captured identities in the catalog for the next open.
fn remember(index: &Option<KeywordIndex>, captured: &[(PathBuf, Option<String>)]) {
    if let Some(db) = index {
        let _ = db.remember_identities(captured);
    }
}
/// The identities of the open list's files, sent as one snapshot.
#[derive(Default)]
struct Identities {
    /// The latest of each file: remembered from the catalog at the first open,
    /// then kept here. A file is opened again only when it has none.
    observed: HashMap<PathBuf, Option<String>>,
    /// Files still to be opened for theirs.
    queue: VecDeque<PathBuf>,
    /// A snapshot is due when the queue is empty: the serial of the changes
    /// made in NoirView when it was asked for.
    wanted: Option<u64>,
    /// Those of this pass. Stored when it ends (one write): reading a changed
    /// file's keywords updates its file state, which would clear an identity
    /// stored earlier. An interrupted pass only means opening the files again
    /// next time.
    captured: Vec<(PathBuf, Option<String>)>,
}
impl Identities {
    /// A snapshot of `files` is wanted; those `changed` are opened again.
    fn ask(&mut self, changed: &dyn Fn(&Path) -> bool, files: &[PathBuf], revisions: &Revisions) {
        self.wanted = Some(revisions.0.lock().unwrap().serial);
        self.observed.retain(|path, _| !changed(path));
        self.queue_unknown(files);
    }
    fn queue_unknown(&mut self, files: &[PathBuf]) {
        self.queue = (files.iter())
            .filter(|path| !self.observed.contains_key(*path))
            .cloned()
            .collect();
    }
    /// Opens the next file, or sends the snapshot when all are known. `false`
    /// when nobody listens any more.
    fn step(
        &mut self,
        files: &[PathBuf],
        revisions: &Revisions,
        send: &impl Fn(Update) -> bool,
    ) -> bool {
        if let Some(path) = self.queue.pop_front() {
            let identity = crate::identity::capture(&path);
            self.captured.push((path.clone(), identity.clone()));
            self.observed.insert(path, identity);
            return true;
        }
        // Come to the list since.
        self.queue_unknown(files);
        if !self.queue.is_empty() {
            return true;
        }
        let Some(serial) = self.wanted.take() else {
            return true;
        };
        let paths = files.iter().map(|path| {
            let identity = self.observed[path].clone();
            (path.clone(), crate::identity::Observation { identity })
        });
        let snapshot = crate::identity::Snapshot {
            serial,
            paths: paths.collect(),
        };
        if self.observed.len() > files.len() {
            let listed: HashSet<&PathBuf> = files.iter().collect();
            self.observed.retain(|path, _| listed.contains(path));
        }
        // Changed in NoirView meanwhile: its own notification asks again.
        serial != revisions.0.lock().unwrap().serial || send(Update::Identities(Arc::new(snapshot)))
    }
}
/// How one queued path is looked at (`IndexWork::pop`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Check {
    /// Read even if its file state is the one read before.
    force: bool,
    /// Unchanged: its known keywords are sent again (`IndexWork::check`).
    resend: bool,
    /// Reported changed: a row another reader (the folder watcher) stored
    /// for its present state is used instead of a read (`IndexWork::changed`).
    shared: bool,
}
#[derive(Default)]
struct IndexWork {
    pending: HashMap<PathBuf, bool>,
    urgent: HashSet<PathBuf>,
    high: VecDeque<PathBuf>,
    low: VecDeque<PathBuf>,
    /// Checked after lost notifications: when unchanged, their known
    /// keywords are sent again (rows sent before were for the older
    /// generation and are not applied).
    resend: HashSet<PathBuf>,
    /// Reported new or changed by the file system (`Check::shared`).
    shared: HashSet<PathBuf>,
}
impl IndexWork {
    /// Reported new or changed: read, unless the folder watcher has already
    /// stored a row for the state it is in now. A path already queued
    /// otherwise (the first pass, a rebuild) keeps its own kind of check.
    fn changed(&mut self, path: PathBuf) {
        if !self.pending.contains_key(&path) {
            self.shared.insert(path.clone());
        }
        self.schedule(path, true, true);
    }
    /// After lost notifications: `path` is checked against its stored
    /// fingerprint and read only if it differs.
    fn check(&mut self, path: PathBuf) {
        self.resend.insert(path.clone());
        self.schedule(path, false, true);
    }
    fn schedule(&mut self, path: PathBuf, force: bool, urgent: bool) {
        let fresh = !self.pending.contains_key(&path);
        self.pending
            .entry(path.clone())
            .and_modify(|f| *f |= force)
            .or_insert(force);
        if urgent {
            if self.urgent.insert(path.clone()) {
                self.high.push_back(path);
            }
        } else if fresh {
            self.low.push_back(path);
        }
    }
    /// The next path and how it is looked at.
    fn pop(&mut self) -> Option<(PathBuf, Check)> {
        let path = loop {
            if let Some(path) = self.high.pop_front() {
                self.urgent.remove(&path);
                if self.pending.contains_key(&path) {
                    break path;
                }
            } else {
                let path = self.low.pop_front()?;
                if self.pending.contains_key(&path) {
                    break path;
                }
            }
        };
        let force = self.pending.remove(&path).unwrap_or_default();
        let resend = self.resend.remove(&path);
        let shared = self.shared.remove(&path);
        Some((
            path,
            Check {
                force,
                resend,
                shared,
            },
        ))
    }
}
#[allow(clippy::too_many_arguments)]
fn index_one<F: Into<metadata::Found>>(
    path: &Path,
    listed: Option<&Fingerprint>,
    check: Check,
    catalog: Option<&KeywordIndex>,
    cached: &mut HashMap<Vec<u8>, CachedKeywords>,
    writes: &mut Vec<(Vec<u8>, CachedKeywords)>,
    current: &impl Fn() -> bool,
    revisions: &Revisions,
    read: &mut impl FnMut(&Path) -> Result<F>,
    progress: &mut Progress,
    retries: &mut Retries,
) -> Option<Keywords> {
    let Check {
        force,
        resend,
        shared,
    } = check;
    #[cfg(test)]
    std::thread::sleep(crate::identity::CAPTURE_TIME.get());
    let (revision, generation) = revisions.snapshot(path);
    let key = keyword_index::key(path);
    // Unchanged: its known keywords again when asked (else nothing).
    let known = |cached: &HashMap<Vec<u8>, CachedKeywords>, key: &[u8], send: bool| {
        Ok(cached
            .get(key)
            .filter(|_| send)
            .map(|row| (row.tags.clone(), row.rating)))
    };
    let result = (|| -> Result<Option<(crate::model::Tags, Option<i8>)>> {
        if !revision.is_multiple_of(2) {
            return Ok(None);
        }
        // The listing matches the stored fingerprint: unchanged, no system call.
        // (The stored value is always one read from the file itself.)
        if !force && keyword_index::listed_current(listed, cached.get(&key)) {
            progress.cached += 1;
            return known(cached, &key, resend);
        }
        let before = Fingerprint::capture(path)?;
        if !force && before.reusable() && cached.get(&key).is_some_and(|row| row.stamp == before) {
            // Sent as the catalog's word only: now it is the file's.
            progress.cached += 1;
            return known(cached, &key, true);
        }
        // Reported changed, and the folder watcher has read it in the state
        // it is in now, one this reader has not read: its row is used, as
        // the watcher uses this reader's rows. The state this reader read
        // last (an edit that kept size and times) is read again.
        if shared && before.reusable() && cached.get(&key).is_none_or(|row| row.stamp != before) {
            if let Some(row) = catalog.and_then(|c| c.get_stored(path, &before).ok().flatten()) {
                progress.cached += 1;
                let found = (row.tags.clone(), row.rating);
                retries.done(path);
                crate::failures::resolved(path, crate::failures::What::Keywords);
                cached.insert(key.clone(), row);
                return Ok(Some(found));
            }
        }
        progress.read += 1;
        // Keyword reads step aside briefly while visible grid tiles wait.
        // (Tests run many grids at once, and this is one count for them all.)
        if !cfg!(test) {
            crate::disk::yield_to_grid(Duration::from_millis(200));
        }
        let Some(row) = keyword_index::read_verified(path, before, &mut *read)? else {
            return Ok(None);
        };
        if !current() || revisions.snapshot(path) != (revision, generation) {
            return Ok(None);
        }
        let found = (row.tags.clone(), row.rating);
        retries.done(path);
        crate::failures::resolved(path, crate::failures::What::Keywords);
        cached.insert(key.clone(), row.clone());
        writes.push((key, row));
        Ok(Some(found))
    })();
    match result {
        Ok(Some((tags, rating))) => Some(Keywords {
            path: path.to_path_buf(),
            tags,
            rating,
            current: true,
            revision,
            generation,
        }),
        // Perhaps still being written: read again shortly, not yet counted.
        Err(_) if retries.again(path, force) => None,
        Err(e) => {
            progress.failed += 1;
            crate::failures::record(crate::failures::What::Keywords, path, format!("{e:#}"));
            None
        }
        _ => None,
    }
}
/// Stores what the pass read; while another process holds the index, tried
/// for a while (and as long as the folder stays open).
fn finish(index: &KeywordIndex, current: &impl Fn() -> bool) -> anyhow::Result<()> {
    let mut tries = 0;
    loop {
        match index.finish() {
            Err(e) if tries < FINISH_TRIES && crate::catalog::is_busy(&e) && current() => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(500));
            }
            done => return done,
        }
    }
}
/// Tries of storing a finished pass, each up to 2.5 s apart.
const FINISH_TRIES: u32 = 12;
fn flush(
    index: &mut Option<KeywordIndex>,
    folder: &Path,
    recursive: bool,
    writes: &mut Vec<(Vec<u8>, CachedKeywords)>,
    send: &impl Fn(Update) -> bool,
) {
    if writes.is_empty() {
        return;
    }
    if let Some(db) = index {
        match db.store(folder, recursive, writes) {
            // Held by another NoirView process: the rows wait in the index
            // for the next group, or the end of the pass.
            Err(e) if crate::catalog::is_busy(&e) => {}
            Err(e) => {
                send(Update::Warning(format!(
                    "Keyword index could not be saved: {e:#}"
                )));
                *index = None;
            }
            Ok(()) => {}
        }
    }
    writes.clear();
}
/// Apply only results from the active scope and current image revision.
pub fn apply_keywords(
    lib: &mut Library,
    paths: &impl model::Members,
    loader: &FolderLoader,
    entries: Vec<Keywords>,
) -> bool {
    let mut changed = false;
    for item in entries {
        if !paths.has(&item.path) || !loader.accepts(&item) {
            continue;
        }
        changed |= lib.learn_words(&item.tags);
        if lib.settings.marks_in_images && item.current {
            changed |= lib.rating_read(&item.path, item.rating);
        }
        // For the open list only: not saved with the library.
        changed |= lib.photos.set_keywords(item.path, item.tags);
    }
    changed
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[test]
    fn a_read_failing_on_a_file_being_written_is_tried_again_not_counted() {
        let dir = tempfile::tempdir().unwrap();
        let young = dir.path().join("new.png");
        fs::write(&young, b"half").unwrap();
        // Gone (or long unchanged, which a test cannot make: a new file's
        // creation time is now): unreadable at once.
        let old = dir.path().join("gone.png");
        let mut retries = Retries::default();
        // Just written: again later, a few times, then it counts.
        for _ in 0..RETRIES {
            assert!(retries.again(&young, false));
        }
        assert!(!retries.again(&young, false));
        assert_eq!(retries.due.len(), 1, "queued once");
        assert!(retries.take_due().is_empty(), "not yet");
        assert!(retries.next().is_some());
        // Unreadable at once, unless the watcher has just reported it (a
        // copy keeps its old modification time).
        assert!(!retries.again(&old, false));
        assert!(retries.again(&old, true));
        // Read after all: its tries start over.
        assert!(retries.again(&young, false));
        retries.done(&young);
        assert!(!retries.tried.contains_key(&young));
    }
    #[test]
    fn a_folder_that_is_not_there_is_told_of_in_plain_words() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let mut loader = FolderLoader::new(|| {});
        loader.start(gone.clone(), true, None, false);
        let end = std::time::Instant::now() + Duration::from_secs(20);
        let told = loop {
            match loader.try_recv() {
                Ok(Update::Error(told)) => break told,
                Ok(_) => {}
                Err(_) => {
                    assert!(std::time::Instant::now() < end, "nothing told");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        let expected = format!("This image or folder was not found:\n{}\n", gone.display());
        assert!(told.starts_with(&expected), "{told}");
    }
    #[test]
    fn skipped_entries_are_reported_once_and_again_only_when_their_number_changes() {
        let scanned = |skipped: usize| model::Scanned {
            paths: vec![],
            skipped,
            first_skipped: (skipped > 0).then(|| "locked".to_string()),
            ..Default::default()
        };
        let mut previous = 0;
        assert_eq!(skip_change(&mut previous, &scanned(0)), None);
        assert!(skip_change(&mut previous, &scanned(1)).is_some());
        // The same skipped entry on a rescan: nothing new to say.
        assert_eq!(skip_change(&mut previous, &scanned(1)), None);
        assert!(skip_change(&mut previous, &scanned(2)).is_some());
        // All readable again: no note, but a later failure is reported.
        assert_eq!(skip_change(&mut previous, &scanned(0)), None);
        assert!(skip_change(&mut previous, &scanned(1)).is_some());
    }
    use std::{
        fs,
        sync::atomic::{AtomicBool, AtomicUsize},
    };
    #[test]
    fn watched_folders_open_as_one_list_and_a_missing_one_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir_all(&b).unwrap();
        // The same name in both, and one in a subfolder of a.
        for p in [
            a.join("same.jpg"),
            b.join("same.jpg"),
            a.join("sub/deep.jpg"),
        ] {
            image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
                .save(&p)
                .unwrap();
        }
        let gone = dir.path().join("gone");
        let mut loader = FolderLoader::new(|| {});
        loader.start_roots(
            vec![(a.clone(), true), (b.clone(), false), (gone.clone(), true)],
            None,
            false,
            |path: &Path| {
                Ok(BTreeSet::from([path
                    .parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()]))
            },
        );
        let mut files = None;
        let mut notes = vec![];
        let mut tags = HashMap::new();
        loop {
            match next_update(&loader, Duration::from_secs(8)) {
                Update::Files(f) => files = Some(f.files),
                Update::Warning(w) => notes.push(w),
                Update::Keywords(rows) => {
                    for row in rows {
                        tags.insert(row.path.clone(), row.tags.clone());
                    }
                }
                Update::Complete(_) => break,
                Update::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        let files = files.unwrap();
        let mut listed: Vec<_> = files.iter().cloned().collect();
        listed.sort();
        assert_eq!(
            listed,
            vec![
                a.join("same.jpg"),
                a.join("sub/deep.jpg"),
                b.join("same.jpg")
            ]
        );
        assert!(
            notes
                .iter()
                .any(|n| n.contains("left out") && n.contains("gone")),
            "{notes:?}"
        );
        // Every image's keywords come from its own folder.
        assert_eq!(tags.len(), 3);
        assert!(tags[&b.join("same.jpg")].contains("b"));
        // A new image in the second folder joins the list.
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
            .save(b.join("new.jpg"))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            assert!(Instant::now() < deadline, "the new image did not come");
            if let Ok(Update::Files(f)) = loader.try_recv() {
                if f.files.contains(&b.join("new.jpg")) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        loader.cancel();
    }
    #[test]
    fn watched_folders_keep_their_own_catalog_rows_between_openings() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        for p in [a.join("same.jpg"), b.join("same.jpg"), b.join("other.jpg")] {
            image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
                .save(&p)
                .unwrap();
        }
        let database = dir.path().join("index.sqlite3");
        let roots = vec![(a.clone(), false), (b.clone(), false)];
        let open = |reads: &AtomicUsize| {
            let active = AtomicBool::new(true);
            let updates = Mutex::new(vec![]);
            let revisions = Revisions::default();
            let changes = Arc::new(ChangeInbox::new(revisions.clone(), Arc::new(|| {})));
            run_roots(
                roots.clone(),
                None,
                Some(database.clone()),
                false,
                &|u| {
                    let done = matches!(u, Update::Complete(_) | Update::Error(_));
                    updates.lock().unwrap().push(u);
                    if done {
                        active.store(false, Ordering::Relaxed);
                    }
                    true
                },
                &|| active.load(Ordering::Relaxed),
                &revisions,
                changes,
                |path: &Path| {
                    reads.fetch_add(1, Ordering::Relaxed);
                    Ok(BTreeSet::from([path
                        .parent()
                        .unwrap()
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()]))
                },
            );
            updates.into_inner().unwrap()
        };
        let warnings = |updates: &[Update]| {
            updates
                .iter()
                .filter_map(|u| match u {
                    Update::Warning(w) => Some(w.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let reads = AtomicUsize::new(0);
        let first = open(&reads);
        assert_eq!(reads.load(Ordering::Relaxed), 3);
        assert!(warnings(&first).is_empty(), "{:?}", warnings(&first));
        // Opened again: every row is found, nothing is read again and the
        // catalog is not refused.
        let second = open(&reads);
        assert!(warnings(&second).is_empty(), "{:?}", warnings(&second));
        assert_eq!(reads.load(Ordering::Relaxed), 3);
        let cached: HashMap<PathBuf, _> = second
            .iter()
            .filter_map(|u| match u {
                Update::Keywords(rows) => Some(rows.clone()),
                _ => None,
            })
            .flatten()
            .map(|k| (k.path, k.tags))
            .collect();
        assert_eq!(cached.len(), 3);
        assert!(cached[&a.join("same.jpg")].contains("a"));
        assert!(cached[&b.join("same.jpg")].contains("b"));
        // An image removed while closed: its row goes, the other folder's
        // rows stay.
        fs::remove_file(b.join("other.jpg")).unwrap();
        let third = open(&reads);
        assert!(warnings(&third).is_empty(), "{:?}", warnings(&third));
        assert_eq!(reads.load(Ordering::Relaxed), 3);
        let index = KeywordIndex::open(&database).unwrap();
        let mut known = index.known_paths(&a, false).unwrap();
        known.extend(index.known_paths(&b, false).unwrap());
        known.sort();
        assert_eq!(known, vec![a.join("same.jpg"), b.join("same.jpg")]);
    }
    fn next_update(loader: &FolderLoader, timeout: Duration) -> Update {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(update) = loader.try_recv() {
                return update;
            }
            assert!(Instant::now() < deadline, "folder update timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn run_once(
        folder: &Path,
        database: &Path,
        read: impl FnMut(&Path) -> Result<BTreeSet<String>>,
    ) -> (Vec<Update>, Progress) {
        let active = AtomicBool::new(true);
        let updates = Mutex::new(vec![]);
        let revisions = Revisions::default();
        let changes = Arc::new(ChangeInbox::new(revisions.clone(), Arc::new(|| {})));
        run(
            folder.to_path_buf(),
            false,
            Some(database.to_path_buf()),
            false,
            &|u| {
                let done = matches!(u, Update::Complete(_) | Update::Error(_));
                updates.lock().unwrap().push(u);
                if done {
                    active.store(false, Ordering::Relaxed);
                }
                true
            },
            &|| active.load(Ordering::Relaxed),
            &revisions,
            changes,
            read,
        );
        let updates = updates.into_inner().unwrap();
        let complete = updates
            .iter()
            .find_map(|u| {
                if let Update::Complete(p) = u {
                    Some(*p)
                } else {
                    None
                }
            })
            .expect("index should complete");
        (updates, complete)
    }
    #[test]
    fn identities_are_remembered_while_files_are_unchanged() {
        use crate::identity::CAPTURES;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("photos");
        fs::create_dir_all(&folder).unwrap();
        let bmp = |p: &Path, side: u32| {
            image::RgbImage::from_pixel(side, side, image::Rgb([1, 2, 3]))
                .save(p)
                .unwrap()
        };
        let paths: Vec<_> = ["a.bmp", "b.bmp", "c.bmp"]
            .iter()
            .map(|n| folder.join(n))
            .collect();
        for p in &paths {
            bmp(p, 8);
        }
        let database = dir.path().join("index.sqlite3");
        let open = || {
            CAPTURES.with(|c| c.set(0));
            let (updates, _) = run_once(&folder, &database, |_| Ok(BTreeSet::new()));
            let snapshot = updates
                .iter()
                .find_map(|u| match u {
                    Update::Identities(s) => Some(s.clone()),
                    _ => None,
                })
                .expect("an identity snapshot");
            (CAPTURES.with(|c| c.get()), snapshot)
        };
        // First open: every file; second, unchanged: none, with the same identities.
        let (captures, first) = open();
        assert_eq!(captures, 3);
        let (captures, second) = open();
        assert_eq!(captures, 0);
        for p in &paths {
            assert_eq!(first.paths[p].identity, second.paths[p].identity);
            assert!(second.paths[p].identity.is_some());
        }
        // A file replaced by one of another size: opened again.
        let replacement = dir.path().join("other.bmp");
        bmp(&replacement, 9);
        fs::rename(&replacement, &paths[0]).unwrap();
        let (captures, third) = open();
        assert_eq!(captures, 1);
        assert_eq!(
            third.paths[&paths[0]].identity,
            crate::identity::capture(&paths[0])
        );
        // A new file: captured once, then remembered.
        let added = folder.join("d.bmp");
        bmp(&added, 8);
        assert_eq!(open().0, 1);
        assert_eq!(open().0, 0);
    }
    #[test]
    fn after_changes_only_changed_and_new_files_are_opened_again() {
        use crate::identity::CAPTURES;
        let dir = tempfile::tempdir().unwrap();
        let mut files: Vec<PathBuf> = (0..100)
            .map(|i| {
                let p = dir.path().join(format!("{i:03}.bin"));
                fs::write(&p, [i as u8]).unwrap();
                p
            })
            .collect();
        let revisions = Revisions::default();
        let last = Mutex::new(None);
        let send = |u: Update| {
            if let Update::Identities(s) = u {
                *last.lock().unwrap() = Some(s);
            }
            true
        };
        let mut identities = Identities::default();
        let snapshot =
            |files: &[PathBuf], identities: &mut Identities, changed: &dyn Fn(&Path) -> bool| {
                CAPTURES.with(|c| c.set(0));
                identities.ask(changed, files, &revisions);
                while identities.wanted.is_some() {
                    assert!(identities.step(files, &revisions, &send));
                }
                let captured = std::mem::take(&mut identities.captured);
                assert_eq!(captured.len(), CAPTURES.with(|c| c.get()));
                captured.len()
            };
        assert_eq!(snapshot(&files, &mut identities, &|_| false), 100);
        // One dirty path: one capture.
        let dirty = files[42].clone();
        assert_eq!(snapshot(&files, &mut identities, &|p| p == dirty), 1);
        // A rescan adding two files: two.
        for name in ["new-a.bin", "new-b.bin"] {
            let p = dir.path().join(name);
            fs::write(&p, b"n").unwrap();
            files.push(p);
        }
        assert_eq!(snapshot(&files, &mut identities, &|_| false), 2);
        // Lost events (refresh all): every file.
        assert_eq!(snapshot(&files, &mut identities, &|_| true), 102);
        // A removed path is gone from the next snapshot and from memory.
        let removed = files.remove(0);
        assert_eq!(snapshot(&files, &mut identities, &|_| false), 0);
        let sent = last.lock().unwrap().clone().unwrap();
        assert!(!sent.paths.contains_key(&removed) && !identities.observed.contains_key(&removed));
        assert_eq!(sent.paths.len(), 101);
    }
    #[test]
    fn a_warm_reopen_checks_the_cache_against_the_listing_only() {
        use keyword_index::CAPTURES;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("photos");
        fs::create_dir_all(&folder).unwrap();
        let paths: Vec<_> = ["a.bmp", "b.bmp", "c.bmp"]
            .iter()
            .map(|n| {
                let p = folder.join(n);
                image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3]))
                    .save(&p)
                    .unwrap();
                p
            })
            .collect();
        fs::write(crate::metadata::sidecar(&paths[1]), "<x/>").unwrap();
        // The listing gives the same fingerprints as asking each file.
        let scanned = model::scan(&folder, false).unwrap();
        for p in &paths {
            assert_eq!(
                scanned.listed[p],
                keyword_index::Fingerprint::capture(p).unwrap(),
                "{}",
                p.display()
            );
        }
        let database = dir.path().join("index.sqlite3");
        let reads = Mutex::new(Vec::new());
        let read = |p: &Path| {
            reads.lock().unwrap().push(p.to_path_buf());
            Ok(BTreeSet::new())
        };
        let (_, cold) = run_once(&folder, &database, read);
        assert_eq!(cold.read, 3);
        // Unchanged: no file asked, nothing read.
        let reopen = |expect_reads: &[&PathBuf]| {
            reads.lock().unwrap().clear();
            CAPTURES.with(|c| c.set(0));
            let (_, progress) = run_once(&folder, &database, read);
            let mut got = reads.lock().unwrap().clone();
            got.sort();
            let mut want: Vec<PathBuf> = expect_reads.iter().map(|p| (*p).clone()).collect();
            want.sort();
            assert_eq!(got, want);
            (progress, CAPTURES.with(|c| c.get()))
        };
        let (progress, captures) = reopen(&[]);
        assert_eq!((progress.read, progress.cached, captures), (0, 3, 0));
        // One image changed: only it is asked (before and after its read).
        image::RgbImage::from_pixel(9, 9, image::Rgb([4, 5, 6]))
            .save(&paths[0])
            .unwrap();
        let (progress, captures) = reopen(&[&paths[0]]);
        assert_eq!((progress.read, captures), (1, 2));
        // A sidecar added, changed and removed: each found on reopen.
        fs::write(crate::metadata::sidecar(&paths[2]), "<x/>").unwrap();
        assert_eq!(reopen(&[&paths[2]]).0.read, 1);
        fs::write(crate::metadata::sidecar(&paths[2]), "<longer/>").unwrap();
        assert_eq!(reopen(&[&paths[2]]).0.read, 1);
        fs::remove_file(crate::metadata::sidecar(&paths[1])).unwrap();
        assert_eq!(reopen(&[&paths[1]]).0.read, 1);
        assert_eq!(reopen(&[]).1, 0);
    }
    /// Until a stored row has been compared with the file, it says nothing of
    /// the image's marks.
    #[test]
    fn a_rating_stored_for_an_earlier_state_of_the_file_changes_no_mark() {
        use crate::ratings::Mark;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("photos");
        fs::create_dir_all(&folder).unwrap();
        let paths = [folder.join("a.bmp"), folder.join("b.bmp")];
        for p in &paths {
            fs::write(p, b"picture").unwrap();
        }
        let database = dir.path().join("index.sqlite3");
        let before = keyword_index::Fingerprint::capture(&paths[0]).unwrap();
        let row = |rating| CachedKeywords {
            stamp: before.clone(),
            tags: Default::default(),
            rating,
        };
        KeywordIndex::open(&database)
            .unwrap()
            .store(
                &folder,
                false,
                &[(keyword_index::key(&paths[0]), row(Some(5)))],
            )
            .unwrap();
        // Written since: now a Favorite, as the library knows.
        fs::write(&paths[0], b"another picture").unwrap();
        let mut lib = Library::default();
        lib.set_mark(&paths[0], Some(Mark::Favorite));
        lib.ratings.set(&paths[0], Some(Mark::Favorite));
        let read = |p: &Path| {
            Ok(metadata::Found {
                rating: (p == paths[0]).then_some(4),
                ..Default::default()
            })
        };
        let loader = FolderLoader::new(|| {});
        let active = AtomicBool::new(true);
        let updates = Mutex::new(vec![]);
        let revisions = Revisions::default();
        run_roots(
            vec![(folder.clone(), false)],
            None,
            Some(database.clone()),
            false,
            &|u| {
                active.fetch_and(!matches!(u, Update::Complete(_)), Ordering::Relaxed);
                updates.lock().unwrap().push(u);
                true
            },
            &|| active.load(Ordering::Relaxed),
            &revisions,
            Arc::new(ChangeInbox::new(revisions.clone(), Arc::new(|| {}))),
            read,
        );
        let open: model::Files = paths.to_vec().into();
        let mut rows = 0;
        for update in updates.into_inner().unwrap() {
            if let Update::Keywords(entries) = update {
                rows += entries.iter().filter(|e| e.path == paths[0]).count();
                apply_keywords(&mut lib, &open, &loader, entries);
                assert_eq!(lib.mark(&paths[0]), Some(Mark::Favorite));
            }
        }
        assert_eq!(rows, 2, "the stored one, then the one read");
    }
    /// Another image in place of one, with its size and date (a copy of it
    /// marked otherwise, moved there while the folder was not open).
    #[cfg(unix)]
    #[test]
    fn an_image_in_place_of_another_of_the_same_size_and_date_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("photos");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.bmp");
        fs::write(&path, b"one").unwrap();
        let date = fs::metadata(&path).unwrap().modified().unwrap();
        let database = dir.path().join("index.sqlite3");
        let read = |p: &Path| Ok(BTreeSet::from([fs::read_to_string(p)?]));
        assert_eq!(run_once(&folder, &database, read).1.read, 1);
        assert_eq!(run_once(&folder, &database, read).1.read, 0);
        std::thread::sleep(Duration::from_millis(20));
        let other = dir.path().join("a.bmp");
        fs::write(&other, b"two").unwrap();
        fs::File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(date)
            .unwrap();
        fs::rename(&other, &path).unwrap();
        let (updates, progress) = run_once(&folder, &database, read);
        assert_eq!(progress.read, 1);
        for update in updates {
            if let Update::Keywords(entries) = update {
                assert!(entries.iter().all(|e| e.tags.contains("two")));
            }
        }
        assert_eq!(run_once(&folder, &database, read).1.read, 0);
    }
    #[test]
    fn keywords_indexed_by_the_folder_watcher_with_subfolders_are_reused() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("photos");
        fs::create_dir_all(folder.join("sub")).unwrap();
        let paths: Vec<_> = ["a.bmp", "b.bmp", "sub/c.bmp"]
            .iter()
            .map(|n| {
                let p = folder.join(n);
                image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3]))
                    .save(&p)
                    .unwrap();
                p
            })
            .collect();
        let database = dir.path().join("index.sqlite3");
        // The watcher stored rows under (photos, subfolders on).
        let rows: Vec<_> = paths
            .iter()
            .map(|p| {
                (
                    keyword_index::key(p),
                    CachedKeywords {
                        rating: None,
                        stamp: keyword_index::Fingerprint::capture(p).unwrap(),
                        tags: BTreeSet::from(["moss".to_string()]).into(),
                    },
                )
            })
            .collect();
        KeywordIndex::open(&database)
            .unwrap()
            .store(&folder, true, &rows)
            .unwrap();
        // The viewer opens the folder without subfolders: nothing is read again.
        let (updates, progress) = run_once(&folder, &database, |p| {
            panic!("read again: {}", p.display())
        });
        assert_eq!((progress.read, progress.cached), (0, 2));
        let tagged: usize = updates
            .iter()
            .filter_map(|u| match u {
                Update::Keywords(rows) => {
                    Some(rows.iter().filter(|r| r.tags.contains("moss")).count())
                }
                _ => None,
            })
            .sum();
        assert_eq!(tagged, 2);
    }
    #[test]
    fn a_catalogued_folder_shows_its_last_list_first_then_what_changed() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let database = data.path().join("keyword-index.sqlite3");
        let make = |name: &str| {
            let p = dir.path().join(name);
            image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
                .save(&p)
                .unwrap();
            p
        };
        // The lists one opening sends, each sorted, until its first pass ends.
        let lists = || -> Vec<Vec<PathBuf>> {
            let (tx, rx) = unbounded();
            let active = Arc::new(AtomicBool::new(true));
            let working = active.clone();
            let (folder, database) = (dir.path().to_path_buf(), database.clone());
            let worker = std::thread::spawn(move || {
                let revisions = Revisions::default();
                let changes = Arc::new(ChangeInbox::new(revisions.clone(), Arc::new(|| {})));
                run(
                    folder,
                    false,
                    Some(database),
                    false,
                    &|u| tx.send(u).is_ok(),
                    &|| working.load(Ordering::Relaxed),
                    &revisions,
                    changes,
                    metadata::read,
                );
            });
            let mut lists = Vec::new();
            loop {
                match rx.recv_timeout(Duration::from_secs(8)).unwrap() {
                    Update::Files(files) => {
                        let mut files = files.files.to_vec();
                        files.sort();
                        lists.push(files);
                    }
                    Update::Complete(_) | Update::Error(_) => break,
                    _ => {}
                }
            }
            active.store(false, Ordering::Relaxed);
            drop(rx);
            worker.join().unwrap();
            lists
        };
        let (a, b) = (make("a.bmp"), make("b.bmp"));
        // Not catalogued yet: the listing only.
        assert_eq!(lists(), vec![vec![a.clone(), b.clone()]]);
        // Unchanged: the catalog's list, and nothing more.
        assert_eq!(lists(), vec![vec![a.clone(), b.clone()]]);
        // Changed while closed: the catalog's list first, then the listing.
        std::fs::remove_file(&b).unwrap();
        let c = make("c.bmp");
        assert_eq!(
            lists(),
            vec![vec![a.clone(), b.clone()], vec![a.clone(), c.clone()]]
        );
        assert_eq!(lists(), vec![vec![a, c]]);
        // Removed while closed: nothing of the catalog's list is shown.
        std::fs::remove_dir_all(dir.path()).unwrap();
        // (Windows: once the last watch has let go of it.)
        let end = Instant::now() + Duration::from_secs(8);
        while dir.path().is_dir() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(lists(), Vec::<Vec<PathBuf>>::new());
    }
    /// The first opening of a large folder on a slow drive: each file is
    /// opened for its identity, which can take minutes.
    #[test]
    fn images_come_and_go_while_the_files_are_opened_for_their_identity() {
        let dir = tempfile::tempdir().unwrap();
        let folder = model::real_path(dir.path());
        let name = |i: usize| folder.join(format!("{i:03}.png"));
        for i in 0..200 {
            fs::write(name(i), [i as u8]).unwrap();
        }
        let (tx, rx) = unbounded();
        let active = Arc::new(AtomicBool::new(true));
        let (working, path) = (active.clone(), folder.clone());
        let worker = std::thread::spawn(move || {
            crate::identity::CAPTURE_TIME.set(Duration::from_millis(100));
            let revisions = Revisions::default();
            let changes = Arc::new(ChangeInbox::new(revisions.clone(), Arc::new(|| {})));
            run(
                path,
                false,
                None,
                false,
                &|u| tx.send(u).is_ok(),
                &|| working.load(Ordering::Relaxed),
                &revisions,
                changes,
                |_| Ok(BTreeSet::new()),
            );
        });
        let opened = std::cell::Cell::new(0);
        let next = || loop {
            match rx.recv_timeout(Duration::from_secs(8)).unwrap() {
                Update::Files(list) => return list.files,
                Update::Progress(p) => opened.set(p.total - p.unopened),
                Update::Identities(_) => panic!("shown only after every file was opened"),
                _ => {}
            }
        };
        assert_eq!(next().len(), 200);
        fs::write(name(300), b"new").unwrap();
        while !next().contains(&name(300)) {}
        fs::remove_file(name(7)).unwrap();
        while next().contains(&name(7)) {}
        assert!((1..200).contains(&opened.get()), "{}", opened.get());
        active.store(false, Ordering::Relaxed);
        worker.join().unwrap();
    }
    #[test]
    fn live_images_wake_while_reader_is_blocked_and_dirty_keywords_take_priority() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = ["00.bmp", "01.bmp", "99.bmp"]
            .into_iter()
            .map(|n| {
                let p = dir.path().join(n);
                image::RgbImage::from_pixel(8, 12, image::Rgb([30, 40, 50]))
                    .save(&p)
                    .unwrap();
                p
            })
            .collect();
        metadata::write(&paths[1], &BTreeSet::from(["old".into()])).unwrap();
        let (entered, ack) = bounded(1);
        let (release, wait) = bounded(1);
        let (reads, read_rx) = unbounded();
        let first = paths[0].clone();
        let mut gated = false;
        let mut loader = FolderLoader::new(|| {});
        loader.start_reader(dir.path().into(), false, None, false, move |path| {
            reads.send(path.to_path_buf()).unwrap();
            if path == first && !gated {
                gated = true;
                entered.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(8))?;
            }
            metadata::read(path)
        });
        ack.recv_timeout(Duration::from_secs(8)).unwrap();
        image::RgbImage::from_pixel(12, 8, image::Rgb([130, 140, 150]))
            .save(&paths[1])
            .unwrap();
        metadata::write(&paths[1], &BTreeSet::from(["new".into()])).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            assert!(Instant::now() < deadline);
            if let Update::ImagesChanged(changed) = next_update(&loader, Duration::from_secs(8)) {
                if changed.contains(&paths[1]) {
                    break;
                }
            }
        }
        // No metadata read has completed. Pixel invalidation comes independently.
        assert_eq!(
            read_rx.try_iter().collect::<Vec<_>>(),
            vec![paths[0].clone()]
        );
        release.send(()).unwrap();
        let mut tags = None;
        loop {
            match next_update(&loader, Duration::from_secs(8)) {
                Update::Keywords(rows) => {
                    for row in rows {
                        if row.path == paths[1] && loader.accepts(&row) {
                            tags = Some(row.tags);
                        }
                    }
                }
                Update::Complete(_) => break,
                _ => {}
            }
        }
        assert_eq!(tags, Some(["new"].into_iter().collect()));
        let reads: Vec<_> = read_rx.try_iter().collect();
        assert_eq!(reads.first(), Some(&paths[1]));
        assert!(
            reads.iter().position(|p| p == &paths[1]).unwrap()
                < reads.iter().position(|p| p == &paths[2]).unwrap()
        );
    }
    /// A minimised window looks at nothing for a while.
    #[test]
    fn the_files_are_opened_though_nobody_looks_how_far_it_is() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..30 {
            fs::write(dir.path().join(format!("{i:03}.png")), [i as u8]).unwrap();
        }
        // Told every 100 ms: more than fit in line. (Called on the reader's
        // thread too.)
        let mut loader =
            FolderLoader::new(|| crate::identity::CAPTURE_TIME.set(Duration::from_millis(60)));
        let (entered, ack) = unbounded();
        loader.start_reader(dir.path().into(), false, None, false, move |_| {
            entered.send(()).unwrap();
            Ok(BTreeSet::new())
        });
        ack.recv_timeout(Duration::from_secs(8)).unwrap();
        let mut told = 0;
        loop {
            match next_update(&loader, Duration::from_secs(8)) {
                Update::Progress(_) => told += 1,
                Update::Complete(p) => break assert!(p.read == 30 && !p.stopped()),
                _ => {}
            }
        }
        assert!(told > 0);
    }
    #[test]
    fn images_come_and_go_after_the_reading_was_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let folder = model::real_path(dir.path());
        for i in 0..20 {
            fs::write(folder.join(format!("{i:03}.png")), [i as u8]).unwrap();
        }
        let (entered, ack) = bounded(1);
        let (release, wait) = bounded(1);
        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        let mut loader = FolderLoader::new(|| {});
        loader.start_reader(folder.clone(), false, None, false, move |_| {
            if count.fetch_add(1, Ordering::Relaxed) == 0 {
                entered.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(8))?;
            }
            Ok(BTreeSet::new())
        });
        ack.recv_timeout(Duration::from_secs(8)).unwrap();
        loader.stop_reading();
        release.send(()).unwrap();
        loop {
            if let Update::Complete(p) = next_update(&loader, Duration::from_secs(8)) {
                break assert!(p.stopped() && p.total == 20, "{p:?}");
            }
        }
        let next = || loop {
            if let Update::Files(list) = next_update(&loader, Duration::from_secs(8)) {
                return list.files;
            }
        };
        let new = folder.join("new.png");
        fs::write(&new, b"new").unwrap();
        while !next().contains(&new) {}
        fs::remove_file(folder.join("007.png")).unwrap();
        while next().len() != 20 {}
        assert_eq!(reads.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn queued_warm_keywords_cannot_overwrite_a_timestamp_preserving_sidecar_edit() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("00.bmp");
        let changed = dir.path().join("01.bmp");
        for path in [&first, &changed] {
            image::RgbImage::from_pixel(8, 12, image::Rgb([30, 40, 50]))
                .save(path)
                .unwrap();
        }
        metadata::write(&changed, &BTreeSet::from(["old".into()])).unwrap();
        let database = dir.path().join("index.sqlite3");
        run_once(dir.path(), &database, metadata::read);
        image::RgbImage::from_pixel(12, 8, image::Rgb([80, 40, 50]))
            .save(&first)
            .unwrap();
        let (entered, ack) = bounded(1);
        let (release, wait) = bounded(1);
        let mut gated = false;
        let mut loader = FolderLoader::new(|| {});
        // Force the slow verification pass while the existing cache is queued.
        loader.start_reader(
            dir.path().into(),
            false,
            Some(database),
            false,
            move |path| {
                if !gated {
                    gated = true;
                    entered.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(8))?;
                }
                metadata::read(path)
            },
        );
        ack.recv_timeout(Duration::from_secs(8)).unwrap();
        let side = metadata::sidecar(&changed);
        let stamp = fs::metadata(&side).unwrap().modified().unwrap();
        let bytes = fs::read_to_string(&side).unwrap().replace(">old<", ">new<");
        fs::write(&side, bytes).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&side)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while loader.revisions.snapshot(&changed).0 == 0 {
            assert!(
                Instant::now() < deadline,
                "watch event not collected during blocked read"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let told: Vec<_> = loader.rx.try_iter().collect();
        let stale: Vec<_> = (told.iter())
            .filter_map(|u| {
                if let Update::Keywords(rows) = u {
                    Some(rows)
                } else {
                    None
                }
            })
            .flatten()
            .collect();
        assert!(
            (stale.iter()).any(|r| r.path == changed && r.tags.contains("old")),
            "{told:?} {:?}",
            loader.revisions.snapshot(&changed)
        );
        assert!(stale
            .iter()
            .filter(|r| r.path == changed)
            .all(|r| !loader.accepts(r)));
        release.send(()).unwrap();
        let mut fresh = None;
        loop {
            match next_update(&loader, Duration::from_secs(8)) {
                Update::Keywords(rows) => {
                    for row in rows {
                        if row.path == changed && loader.accepts(&row) {
                            fresh = Some(row.tags);
                        }
                    }
                }
                Update::Complete(_) => break,
                _ => {}
            }
        }
        assert_eq!(fresh, Some(["new"].into_iter().collect()));
    }
    #[test]
    fn a_new_image_in_a_subfolder_is_listed() {
        // Wine tells nothing of what happens in a subfolder that was there
        // before the watching began.
        if std::env::var_os("WINEPREFIX").is_some() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("a").join("b");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("1.png"), b"one").unwrap();
        let mut loader = FolderLoader::new(|| {});
        loader.start_reader(
            dir.path().into(),
            true,
            None,
            false,
            |_| Ok(BTreeSet::new()),
        );
        while !matches!(
            next_update(&loader, Duration::from_secs(8)),
            Update::Complete(_)
        ) {}
        let new = sub.join("2.png");
        fs::write(&new, b"two").unwrap();
        loop {
            if let Update::Files(list) = next_update(&loader, Duration::from_secs(8)) {
                if list.files.contains(&new) {
                    break;
                }
            }
        }
    }
    #[test]
    fn leaving_a_folder_that_is_changing_stops_nothing() {
        // On Windows, the watching library (notify 8.2.1) could read on with
        // the number of a folder it had closed: a thread that had got the
        // same number for a folder of its own then waited for ever.
        for round in 0..60 {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join("sub")).unwrap();
            fs::write(dir.path().join("1.png"), b"one").unwrap();
            let mut loader = FolderLoader::new(|| {});
            loader.start_reader(
                dir.path().into(),
                true,
                None,
                false,
                |_| Ok(BTreeSet::new()),
            );
            while !matches!(
                next_update(&loader, Duration::from_secs(8)),
                Update::Complete(_)
            ) {}
            fs::write(dir.path().join(format!("new{round}.png")), b"new").unwrap();
            if round % 2 == 0 {
                fs::remove_file(dir.path().join("1.png")).unwrap();
            }
            drop(loader);
            // (Whether all of it goes at once is not the matter here.)
            let _ = dir.close();
        }
    }
    #[test]
    fn overflow_reconciles_files_and_keywords_after_a_blocked_initial_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for n in 0..4200 {
            let path = dir.path().join(format!("{n:05}.png"));
            fs::write(&path, b"old").unwrap();
            paths.push(path);
        }
        let (entered, ack) = bounded(1);
        let (release, wait) = bounded(1);
        let mut gated = false;
        let mut loader = FolderLoader::new(|| {});
        loader.start_reader(dir.path().into(), false, None, false, move |path| {
            let value = fs::read_to_string(path)?;
            if !gated {
                gated = true;
                entered.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(8))?;
            }
            Ok(BTreeSet::from([value]))
        });
        ack.recv_timeout(Duration::from_secs(8)).unwrap();
        let stamp = fs::metadata(&paths[0]).unwrap().modified().unwrap();
        fs::write(&paths[0], b"new").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&paths[0])
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let removed = paths.pop().unwrap();
        fs::remove_file(&removed).unwrap();
        let added = dir.path().join("added.png");
        fs::write(&added, b"added").unwrap();
        let inbox = loader.changes.as_ref().unwrap();
        // A second large burst while reconciliation is pending stays bounded.
        for path in &paths {
            inbox.record(Ok(notify::Event::new(EventKind::Modify(ModifyKind::Data(
                notify::event::DataChange::Any,
            )))
            .add_path(path.clone())));
        }
        let old = Keywords {
            rating: None,
            current: true,
            path: paths[0].clone(),
            tags: BTreeSet::from(["old".into()]).into(),
            revision: 0,
            generation: 0,
        };
        assert!(!loader.accepts(&old));
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            assert!(Instant::now() < deadline);
            if matches!(
                next_update(&loader, Duration::from_secs(8)),
                Update::ImagesChangedAll
            ) {
                break;
            }
        }
        release.send(()).unwrap();
        let mut files = Vec::new();
        let mut tags = HashMap::new();
        loop {
            match next_update(&loader, Duration::from_secs(12)) {
                Update::Files(rows) => files = rows.files.to_vec(),
                Update::Keywords(rows) => {
                    for row in rows {
                        if loader.accepts(&row) {
                            tags.insert(row.path, row.tags);
                        }
                    }
                }
                Update::Complete(_) => break,
                _ => {}
            }
        }
        let expected = model::scan(dir.path(), false).unwrap().paths;
        assert_eq!(files, expected);
        assert_eq!(tags.len(), expected.len());
        assert_eq!(tags[&paths[0]], BTreeSet::from(["new".into()]));
        assert_eq!(tags[&added], BTreeSet::from(["added".into()]));
        assert!(!tags.contains_key(&removed));
    }
    #[test]
    fn watcher_keeps_collecting_when_ui_result_channel_is_full() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = HashSet::new();
        for n in 0..600 {
            let path = dir.path().join(format!("{n:04}.png"));
            fs::write(&path, b"old").unwrap();
            paths.insert(path);
        }
        let changed = dir.path().join("0000.png");
        let mut loader = FolderLoader::new(|| {});
        loader.start_reader(dir.path().into(), false, None, false, move |path| {
            Ok(BTreeSet::from([fs::read_to_string(path)?]))
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        while loader.rx.len() < 8 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        fs::write(&changed, b"new").unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if loader
                .changes
                .as_ref()
                .unwrap()
                .pixel_delay()
                .is_some_and(|d| d.is_zero())
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "watch callback blocked behind indexing/UI channel"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(loader.rx.len(), 8);
        assert!(
            matches!(loader.try_recv().unwrap(),Update::ImagesChanged(p) if p.contains(&changed))
        );
        let mut library = Library::default();
        library.photos.entry(changed.clone()).or_default().favorite = true;
        loop {
            match next_update(&loader, Duration::from_secs(8)) {
                Update::Keywords(rows) => {
                    apply_keywords(&mut library, &paths, &loader, rows);
                }
                Update::Complete(_) => break,
                _ => {}
            }
        }
        assert_eq!(
            library.photos[&changed].tags,
            BTreeSet::from(["new".into()])
        );
        assert!(library.photos[&changed].favorite);
    }
    /// Windows may tell of a file by the short name that a program used for it.
    #[cfg(windows)]
    #[test]
    fn a_file_used_by_its_short_name_is_the_same_image() {
        let dir = tempfile::tempdir().unwrap();
        let folder = crate::model::real_path(dir.path()).join("photos");
        fs::create_dir(&folder).unwrap();
        let image = |n: usize| folder.join(format!("an image with a long name {n}.jpeg"));
        let all: HashSet<PathBuf> = (0..4).map(image).collect();
        for path in &all {
            fs::write(path, b"x").unwrap();
        }
        let short = crate::model::short_path(&image(1)).unwrap();
        println!("{short:?}");
        let mut loader = FolderLoader::new(|| {});
        loader.start_reader(folder.clone(), false, None, false, |_| Ok(BTreeSet::new()));
        let mut list = HashSet::new();
        let mut until = |what: &str, wanted: &HashSet<PathBuf>| {
            let end = Instant::now() + Duration::from_secs(15);
            // (And nothing more comes after it.)
            let mut since = None;
            while since.is_none_or(|t: Instant| t.elapsed() < Duration::from_millis(700)) {
                assert!(Instant::now() < end, "{what}: {list:?}");
                match loader.try_recv() {
                    Ok(Update::Files(files)) => {
                        list = files.files.iter().cloned().collect();
                        since = None;
                    }
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
                if &list != wanted {
                    since = None;
                } else if since.is_none() {
                    since = Some(Instant::now());
                }
            }
        };
        until("opened", &all);
        let away = dir.path().join("away");
        fs::rename(&short, &away).unwrap();
        let left = all.iter().filter(|p| **p != image(1)).cloned().collect();
        until("taken away by its short name", &left);
        fs::rename(&away, image(1)).unwrap();
        until("put back", &all);
        fs::write(crate::model::short_path(&image(2)).unwrap(), b"new").unwrap();
        until("written by its short name", &all);
        fs::remove_file(crate::model::short_path(&image(3)).unwrap()).unwrap();
        let left = all.iter().filter(|p| **p != image(3)).cloned().collect();
        until("deleted by its short name", &left);
    }
    /// Windows finds a file by its old name too when only the case of its
    /// letters was changed.
    #[test]
    fn an_image_whose_letters_change_case_is_listed_once() {
        let dir = tempfile::tempdir().unwrap();
        let folder = crate::model::real_path(dir.path());
        let image = |n: usize| folder.join(format!("image {n} äö.jpeg"));
        let capital = folder.join("IMAGE 1 ÄÖ.JPEG");
        for n in 0..3 {
            fs::write(image(n), b"x").unwrap();
        }
        let mut loader = FolderLoader::new(|| {});
        loader.start_reader(folder.clone(), false, None, false, |_| Ok(BTreeSet::new()));
        let mut list = HashSet::new();
        for (from, to) in [
            (image(1), image(1)),
            (image(1), capital.clone()),
            (capital, image(1)),
        ] {
            fs::rename(from, &to).unwrap();
            // (Wine leaves the name as it was.)
            if !fs::read_dir(&folder)
                .unwrap()
                .any(|e| e.unwrap().path() == to)
            {
                return;
            }
            let wanted: HashSet<PathBuf> = [image(0), to, image(2)].into();
            let end = Instant::now() + Duration::from_secs(15);
            while list != wanted {
                assert!(Instant::now() < end, "{list:?}, not {wanted:?}");
                match loader.try_recv() {
                    Ok(Update::Files(files)) => list = files.files.iter().cloned().collect(),
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        }
    }
    #[test]
    fn cancelling_an_idle_loader_wakes_its_event_wait() {
        struct Finished(crossbeam_channel::Sender<()>);
        impl Drop for Finished {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.png"), b"a").unwrap();
        let (done, exited) = bounded(1);
        let guard = Finished(done);
        let mut loader = FolderLoader::new(|| {});
        loader.start_reader(dir.path().into(), false, None, false, move |_| {
            let _ = &guard;
            Ok(BTreeSet::new())
        });
        while !matches!(
            next_update(&loader, Duration::from_secs(8)),
            Update::Complete(_)
        ) {}
        loader.cancel();
        exited.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    #[test]
    fn five_thousand_paths_arrive_before_a_blocked_keyword_reader() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..5000 {
            fs::write(dir.path().join(format!("{n:08}.png")), []).unwrap();
        }
        let (tx, rx) = unbounded();
        let (entered_tx, entered_rx) = bounded(1);
        let (permit_tx, permit_rx) = bounded(1);
        let active = Arc::new(AtomicBool::new(true));
        let working = active.clone();
        let path = dir.path().to_path_buf();
        let worker = std::thread::spawn(move || {
            let revisions = Revisions::default();
            let changes = Arc::new(ChangeInbox::new(revisions.clone(), Arc::new(|| {})));
            run(
                path,
                false,
                None,
                false,
                &|u| tx.send(u).is_ok(),
                &|| working.load(Ordering::Relaxed),
                &revisions,
                changes,
                |_| {
                    entered_tx.send(()).ok();
                    permit_rx.recv_timeout(Duration::from_secs(5))?;
                    Ok(BTreeSet::new())
                },
            );
        });
        let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(first,Update::Files(ref paths) if paths.files.len()==5000));
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!rx.try_iter().any(|u| matches!(u, Update::Keywords(_))));
        active.store(false, Ordering::Relaxed);
        permit_tx.send(()).unwrap();
        worker.join().unwrap();
    }
    #[test]
    fn persistent_index_reuses_all_5000_images_and_only_reads_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        fs::create_dir(&images).unwrap();
        for n in 0..5000 {
            fs::write(images.join(format!("{n:08}.png")), []).unwrap();
        }
        let db = dir.path().join("cache.sqlite3");
        let reads = AtomicUsize::new(0);
        let read = |_: &Path| {
            reads.fetch_add(1, Ordering::Relaxed);
            Ok(BTreeSet::from(["indexed".into()]))
        };
        let (_, cold) = run_once(&images, &db, read);
        assert_eq!(cold.read, 5000);
        assert_eq!(cold.failed, 0);
        let before = reads.load(Ordering::Relaxed);
        let (updates, warm) = run_once(&images, &db, read);
        assert_eq!(warm.cached, 5000);
        assert_eq!(warm.read, 0);
        assert_eq!(reads.load(Ordering::Relaxed), before);
        assert!(updates.iter().any(
            |u| matches!(u,Update::Keywords(rows) if rows.iter().any(|r|r.tags.contains("indexed")))
        ));
        fs::write(images.join("00000003.png"), b"changed").unwrap();
        let (_, changed) = run_once(&images, &db, read);
        assert_eq!(changed.read, 1);
        assert_eq!(changed.cached, 4999);
        fs::write(
            metadata::sidecar(&images.join("00000004.png")),
            b"changed sidecar",
        )
        .unwrap();
        let (_, sidecar) = run_once(&images, &db, read);
        assert_eq!(sidecar.read, 1);
        fs::remove_file(images.join("00000005.png")).unwrap();
        let (_, removed) = run_once(&images, &db, read);
        assert_eq!(removed.total, 4999);
        assert_eq!(removed.read, 0);
        eprintln!("5000-image index: cold {:.3}s ({} metadata reads); warm {:.3}s ({} metadata reads); changed: {} read / {} cached",cold.elapsed.as_secs_f64(),cold.read,warm.elapsed.as_secs_f64(),warm.read,changed.read,changed.cached);
    }
    #[test]
    fn after_lost_notifications_only_changed_files_are_read_and_all_keywords_come_again() {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        fs::create_dir(&images).unwrap();
        let paths: Vec<PathBuf> = (0..2000)
            .map(|n| {
                let path = images.join(format!("{n:05}.png"));
                fs::write(&path, format!("v{n}")).unwrap();
                path
            })
            .collect();
        let db = dir.path().join("cache.sqlite3");
        let reads = AtomicUsize::new(0);
        let revisions = Revisions::default();
        let changes = Arc::new(ChangeInbox::new(revisions.clone(), Arc::new(|| {})));
        let active = AtomicBool::new(true);
        let (tx, rx) = crossbeam_channel::unbounded();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                run(
                    images.clone(),
                    false,
                    Some(db.clone()),
                    false,
                    &|u| tx.send(u).is_ok(),
                    &|| active.load(Ordering::Relaxed),
                    &revisions,
                    changes.clone(),
                    |path: &Path| {
                        reads.fetch_add(1, Ordering::Relaxed);
                        Ok(BTreeSet::from([fs::read_to_string(path)?]))
                    },
                )
            });
            // The run stops however the test ends (else a failure would wait
            // for it forever).
            struct Stop<'a>(&'a AtomicBool, &'a ChangeInbox);
            impl Drop for Stop<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Relaxed);
                    self.1.stop();
                }
            }
            let _stop = Stop(&active, &changes);
            // One pass: the keywords applied (as the app applies them).
            let pass = || {
                let mut tags = HashMap::new();
                loop {
                    match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
                        Update::Keywords(rows) => {
                            for row in rows {
                                if revisions.accepts(&row) {
                                    tags.insert(row.path, row.tags);
                                }
                            }
                        }
                        Update::Complete(progress) => return (tags, progress),
                        _ => {}
                    }
                }
            };
            let (first, cold) = pass();
            assert_eq!(first.len(), paths.len());
            assert_eq!(reads.load(Ordering::Relaxed), paths.len());
            // One file changes while notifications are lost (the watcher's
            // buffer overflowed).
            fs::write(&paths[7], "changed, and longer").unwrap();
            changes.record(Ok(notify::Event::new(EventKind::Any)));
            let (second, after) = pass();
            // Only the changed file is read again.
            assert_eq!(reads.load(Ordering::Relaxed), paths.len() + 1);
            assert_eq!((after.read, after.cached), (1, paths.len() - 1));
            // Every file's keywords come again, for the new generation (rows
            // sent before it are no longer applied).
            assert_eq!(second.len(), paths.len());
            assert_eq!(
                second[&paths[7]],
                BTreeSet::from(["changed, and longer".to_owned()])
            );
            assert_eq!(second[&paths[8]], BTreeSet::from(["v8".to_owned()]));
            eprintln!(
                "{} images: cold pass {:.3}s ({} reads); after lost notifications {:.3}s ({} read, {} checked)",
                paths.len(),
                cold.elapsed.as_secs_f64(),
                cold.read,
                after.elapsed.as_secs_f64(),
                after.read,
                after.cached
            );
        });
    }
    #[test]
    fn keywords_read_while_another_process_holds_the_index_are_stored_later() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cache.sqlite3");
        let mut index = Some(KeywordIndex::open(&db).unwrap());
        let folder = dir.path().join("images");
        let row = |i: usize| {
            let path = folder.join(format!("{i}.png"));
            let stamp = Fingerprint::capture(dir.path()).unwrap();
            (
                keyword_index::key(&path),
                CachedKeywords {
                    rating: None,
                    stamp,
                    tags: BTreeSet::from(["k".to_owned()]).into(),
                },
            )
        };
        let mut rows: Vec<_> = (0..crate::catalog::Pending::ROWS).map(row).collect();
        let (held, hold) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let other = {
            let path = KeywordIndex::catalog_path(&db);
            std::thread::spawn(move || {
                let c = rusqlite::Connection::open(path).unwrap();
                c.execute_batch("BEGIN IMMEDIATE;").unwrap();
                held.send(()).unwrap();
                let _ = released.recv();
                c.execute_batch("COMMIT;").unwrap();
            })
        };
        hold.recv().unwrap();
        let warnings = Mutex::new(0);
        flush(&mut index, &folder, true, &mut rows, &|_| {
            *warnings.lock().unwrap() += 1;
            true
        });
        let index = index.expect("the index stays in use");
        assert_eq!(*warnings.lock().unwrap(), 0);
        release.send(()).unwrap();
        other.join().unwrap();
        finish(&index, &|| true).unwrap();
        assert_eq!(
            index.load(&folder, true).unwrap().len(),
            crate::catalog::Pending::ROWS
        );
    }
    #[test]
    fn rows_the_folder_watcher_stored_for_a_files_present_state_are_used_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        fs::create_dir(&images).unwrap();
        let path = |name: &str| images.join(name);
        for name in ["a.png", "b.png", "c.png"] {
            fs::write(path(name), format!("{name} v1")).unwrap();
        }
        let db = dir.path().join("cache.sqlite3");
        let read_paths = Arc::new(Mutex::new(Vec::new()));
        let revisions = Revisions::default();
        let changes = Arc::new(ChangeInbox::new(revisions.clone(), Arc::new(|| {})));
        let active = AtomicBool::new(true);
        let (tx, rx) = crossbeam_channel::unbounded();
        // What the folder watcher does: reads a file and stores its row.
        let watcher_stores = |file: &Path, tags: &str| {
            let mut index = KeywordIndex::open(&db).unwrap();
            let row = CachedKeywords {
                rating: None,
                stamp: Fingerprint::capture(file).unwrap(),
                tags: BTreeSet::from([tags.to_owned()]).into(),
            };
            index
                .store(&images, true, &[(keyword_index::key(file), row)])
                .unwrap();
            index.finish().unwrap();
        };
        let event = |kind: EventKind, file: &Path| {
            changes.record(Ok(notify::Event::new(kind).add_path(file.to_path_buf())));
        };
        let modified = || EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Any));
        std::thread::scope(|scope| {
            {
                let read_paths = read_paths.clone();
                let (tx, images, db, revisions, changes, active) =
                    (&tx, &images, &db, &revisions, changes.clone(), &active);
                scope.spawn(move || {
                    TOLD_BY_HAND.set(true);
                    run(
                        images.clone(),
                        true,
                        Some(db.clone()),
                        false,
                        &|u| tx.send(u).is_ok(),
                        &|| active.load(Ordering::Relaxed),
                        revisions,
                        changes,
                        move |file: &Path| {
                            read_paths.lock().unwrap().push(file.to_path_buf());
                            Ok(BTreeSet::from([fs::read_to_string(file)?]))
                        },
                    )
                });
            }
            struct Stop<'a>(&'a AtomicBool, &'a ChangeInbox);
            impl Drop for Stop<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Relaxed);
                    self.1.stop();
                }
            }
            let _stop = Stop(&active, &changes);
            let pass = || {
                let mut tags = HashMap::new();
                loop {
                    match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
                        Update::Keywords(rows) => {
                            for row in rows {
                                if revisions.accepts(&row) {
                                    tags.insert(row.path, row.tags);
                                }
                            }
                        }
                        Update::Complete(_) => return tags,
                        _ => {}
                    }
                }
            };
            let read_since = |from: usize| read_paths.lock().unwrap()[from..].to_vec();
            pass();
            assert_eq!(read_since(0).len(), 3);
            let tag = |t: &str| -> crate::model::Tags { BTreeSet::from([t.to_owned()]).into() };

            // A new image the watcher has read already: its row, no read.
            let d = path("d.png");
            fs::write(&d, "d v1").unwrap();
            watcher_stores(&d, "d by the watcher");
            let before = read_paths.lock().unwrap().len();
            event(EventKind::Create(notify::event::CreateKind::File), &d);
            let got = pass();
            assert_eq!(read_since(before), Vec::<PathBuf>::new());
            assert_eq!(got[&d], tag("d by the watcher"));

            // A changed image (another size) the watcher has read: its row.
            let a = path("a.png");
            fs::write(&a, "a v2, longer").unwrap();
            watcher_stores(&a, "a by the watcher");
            let before = read_paths.lock().unwrap().len();
            event(modified(), &a);
            let got = pass();
            assert_eq!(read_since(before), Vec::<PathBuf>::new());
            assert_eq!(got[&a], tag("a by the watcher"));

            // Changed keeping its size and time: the state this reader read
            // last, so it is read again whatever the catalog holds.
            let b = path("b.png");
            let stamp = fs::metadata(&b).unwrap().modified().unwrap();
            fs::write(&b, "b.png v2").unwrap();
            fs::OpenOptions::new()
                .write(true)
                .open(&b)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
            watcher_stores(&b, "stale");
            let before = read_paths.lock().unwrap().len();
            event(modified(), &b);
            let got = pass();
            assert_eq!(read_since(before), vec![b.clone()]);
            assert_eq!(got[&b], tag("b.png v2"));

            // New, and the watcher has not read it: read.
            let e = path("e.png");
            fs::write(&e, "e v1").unwrap();
            let before = read_paths.lock().unwrap().len();
            event(EventKind::Create(notify::event::CreateKind::File), &e);
            let got = pass();
            assert_eq!(read_since(before), vec![e.clone()]);
            assert_eq!(got[&e], tag("e v1"));
        });
        // Rebuilding the index reads every image, rows or not.
        let reads = AtomicUsize::new(0);
        let active = AtomicBool::new(true);
        let revisions = Revisions::default();
        run(
            images.clone(),
            true,
            Some(db.clone()),
            true,
            &|u| {
                if matches!(u, Update::Complete(_)) {
                    active.store(false, Ordering::Relaxed);
                }
                true
            },
            &|| active.load(Ordering::Relaxed),
            &revisions,
            Arc::new(ChangeInbox::new(revisions.clone(), Arc::new(|| {}))),
            |file: &Path| {
                reads.fetch_add(1, Ordering::Relaxed);
                Ok(BTreeSet::from([fs::read_to_string(file)?]))
            },
        );
        assert_eq!(reads.load(Ordering::Relaxed), 5);
    }
    /// Stage D, point 5: the viewer and the folder watcher (in the open
    /// program) on the same watched folder, images copied in. How many
    /// metadata reads each does, and so how many images both read.
    /// `NOIRVIEW_D5_IMAGES` sets how many are copied (default 1000).
    #[test]
    #[ignore]
    fn d5_duplicate_work() {
        use crate::watch::{source::DirectorySource, Handle, Setup};
        let n: usize = std::env::var("NOIRVIEW_D5_IMAGES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1000);
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        let source = tmp.path().join("camera");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(tmp.path().join("data")).unwrap();
        let jpeg = |path: &Path, shade: usize| {
            image::RgbImage::from_fn(640, 480, |x, y| {
                image::Rgb([(x as usize ^ shade) as u8, (y as usize + shade) as u8, 90])
            })
            .save(path)
            .unwrap();
        };
        for i in 0..200 {
            jpeg(&root.join(format!("old{i:05}.jpg")), i);
        }
        for i in 0..n {
            jpeg(&source.join(format!("new{i:05}.jpg")), i * 7);
        }
        let db = tmp.path().join("data/keyword-index.sqlite3");
        let folders = vec![crate::model::WatchedFolder {
            path: root.clone(),
            subfolders: true,
            ..Default::default()
        }];
        let cache = Arc::new(crate::thumbnail_cache::ThumbnailCache::new(
            Some(tmp.path().join("thumbs")),
            512,
        ));
        let handle = Handle::start(
            Setup {
                folders: folders.clone(),
                settings: crate::model::Settings::default(),
                cache: cache.clone(),
                proxies: None,
                keyword_db: Some(db.clone()),
                state_db: tmp.path().join("data/watch-state.sqlite3"),
                owner: "test",
                gate: Arc::new(|| true),
                stop_requested: Arc::new(|| false),
            },
            Box::new(DirectorySource::new(&folders)),
        )
        .unwrap();
        let wait = |what: &str, until: &dyn Fn(&crate::watch::Status) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(600);
            loop {
                let s = handle.status();
                if until(&s) {
                    return s;
                }
                assert!(Instant::now() < deadline, "{what}: {s:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait("first pass", &|s| {
            s.state == "watching" && s.thumbnails >= 200
        });
        // The viewer opens the watched folder (its keywords already stored).
        let reads = Arc::new(AtomicUsize::new(0));
        // Read by the viewer although the watcher had stored it already.
        let stored_before = Arc::new(AtomicUsize::new(0));
        let read_by_viewer = Arc::new(Mutex::new(HashSet::new()));
        let mut loader = FolderLoader::new(|| {});
        {
            let (reads, read_by_viewer, stored_before) =
                (reads.clone(), read_by_viewer.clone(), stored_before.clone());
            let index = KeywordIndex::open(&db).unwrap();
            loader.start_reader(root.clone(), true, Some(db.clone()), false, move |path| {
                reads.fetch_add(1, Ordering::Relaxed);
                read_by_viewer.lock().unwrap().insert(path.to_path_buf());
                let stamp = Fingerprint::capture(path)?;
                if index.get_any(path, &stamp)?.is_some() {
                    stored_before.fetch_add(1, Ordering::Relaxed);
                }
                crate::metadata::read(path)
            });
        }
        let drain = |loader: &FolderLoader, quiet: Duration| {
            let mut last = Instant::now();
            let mut passes = 0;
            while last.elapsed() < quiet {
                match loader.try_recv() {
                    Ok(Update::Complete(_)) => {
                        passes += 1;
                        last = Instant::now();
                    }
                    Ok(_) => last = Instant::now(),
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            passes
        };
        drain(&loader, Duration::from_secs(2));
        let opened = reads.load(Ordering::Relaxed);
        let watcher_before = handle.status().keywords;
        let thumbs_before = handle.status().thumbnails;
        read_by_viewer.lock().unwrap().clear();
        reads.store(0, Ordering::Relaxed);
        stored_before.store(0, Ordering::Relaxed);
        // Copied in, one after another (as a file manager copies), with
        // `NOIRVIEW_D5_GAP_MS` between files (a slower disk or network).
        let gap = Duration::from_millis(
            std::env::var("NOIRVIEW_D5_GAP_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        );
        let started = Instant::now();
        for i in 0..n {
            let name = format!("new{i:05}.jpg");
            fs::copy(source.join(&name), root.join(&name)).unwrap();
            std::thread::sleep(gap);
        }
        let copied = started.elapsed();
        let mut passes = 0;
        loop {
            passes += drain(&loader, Duration::from_millis(500));
            let s = handle.status();
            if s.thumbnails >= thumbs_before + n as u64 && s.state == "watching" {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(600), "{s:?}");
        }
        passes += drain(&loader, Duration::from_secs(3));
        let all = started.elapsed();
        let viewer = reads.load(Ordering::Relaxed);
        let distinct = read_by_viewer.lock().unwrap().len();
        let watcher = (handle.status().keywords - watcher_before) as usize;
        let both = (viewer.min(distinct) + watcher).saturating_sub(n);
        eprintln!(
            "D5: opened a watched folder of 200 images: viewer read {opened}. Copied {n} images in ({:.2}s); all done after {:.2}s ({passes} viewer passes). Metadata reads: viewer {viewer} ({distinct} images), watcher {watcher}; read by both: {both} ({:.0}% of the new images), viewer reads beyond one per image: {}; the viewer read {} the watcher had stored already, the watcher {} the viewer had read but not yet stored",
            copied.as_secs_f64(),
            all.as_secs_f64(),
            both as f64 * 100. / n.max(1) as f64,
            viewer.saturating_sub(distinct),
            stored_before.load(Ordering::Relaxed),
            both.saturating_sub(stored_before.load(Ordering::Relaxed)),
        );
        handle.stop();
    }
    #[test]
    fn stale_index_results_cannot_overwrite_edits_or_readd_removed_images() {
        let loader = FolderLoader::new(|| {});
        let path = PathBuf::from("image.png");
        let paths = HashSet::from([path.clone()]);
        let mut lib = Library::default();
        let old = Keywords {
            rating: None,
            current: true,
            path: path.clone(),
            tags: BTreeSet::from(["old".into()]).into(),
            revision: 0,
            generation: 0,
        };
        loader.begin_write(&path);
        assert!(!apply_keywords(
            &mut lib,
            &paths,
            &loader,
            vec![old.clone()]
        ));
        let during = Keywords {
            revision: 1,
            ..old.clone()
        };
        loader.finish_write(&path);
        lib.photos.entry(path.clone()).or_default().tags = ["edited"].into_iter().collect();
        assert!(!apply_keywords(
            &mut lib,
            &paths,
            &loader,
            vec![old, during]
        ));
        assert!(lib.photos[&path].tags.contains("edited"));
        let fresh = Keywords {
            rating: None,
            current: true,
            path: path.clone(),
            tags: BTreeSet::from(["external edit".into()]).into(),
            revision: 2,
            generation: 0,
        };
        assert!(apply_keywords(
            &mut lib,
            &paths,
            &loader,
            vec![fresh.clone()]
        ));
        lib.photos.remove(&path);
        assert!(!apply_keywords(
            &mut lib,
            &HashSet::new(),
            &loader,
            vec![fresh]
        ));
        assert!(!lib.photos.contains_key(&path));
    }
    /// Two saves queued for an image, and its folder opened again between:
    /// nothing read of it counts until both are written, then it does.
    #[test]
    fn an_image_being_written_is_not_read_until_the_last_save_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bmp");
        fs::write(&path, []).unwrap();
        let mut loader = FolderLoader::new(|| {});
        let row = |loader: &FolderLoader| {
            let (revision, generation) = loader.revisions.snapshot(&path);
            Keywords {
                rating: None,
                current: true,
                path: path.clone(),
                tags: Default::default(),
                revision,
                generation,
            }
        };
        assert!(loader.accepts(&row(&loader)));
        loader.begin_write(&path);
        loader.begin_write(&path);
        assert!(!loader.accepts(&row(&loader)));
        loader.start(dir.path().into(), false, None, false);
        assert!(!loader.accepts(&row(&loader)), "still being written");
        loader.finish_write(&path);
        assert!(!loader.accepts(&row(&loader)), "one more");
        loader.finish_write(&path);
        assert!(loader.accepts(&row(&loader)));
    }
    #[test]
    fn a_removed_open_folder_is_reported_and_so_is_its_return() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("photos");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.bmp"), []).unwrap();
        let mut loader = FolderLoader::new(|| {});
        loader.start(dir.clone(), false, None, false);
        while !matches!(
            loader.rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            Update::Complete(_)
        ) {}
        // Moved away (as to the Recycle Bin): no event names the folder itself.
        fs::rename(&dir, parent.path().join("elsewhere")).unwrap();
        let told = |back: bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                assert!(std::time::Instant::now() < deadline, "not told");
                match loader.rx.recv_timeout(Duration::from_secs(10)) {
                    Ok(Update::FolderGone(path)) if !back => return assert_eq!(path, dir),
                    Ok(Update::FolderBack(path)) if back => return assert_eq!(path, dir),
                    Ok(_) => assert!(!back),
                    Err(e) => panic!("{e}"),
                }
            }
        };
        told(false);
        fs::rename(parent.path().join("elsewhere"), &dir).unwrap();
        told(true);
    }
    /// Another program can remove the folder and make it anew at once: what is
    /// put in it later is still followed.
    #[test]
    fn an_open_folder_made_anew_is_followed() {
        if model::under_wine() {
            return;
        }
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("photos");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("a.bmp"), []).unwrap();
        let mut loader = FolderLoader::new(|| {});
        loader.start(dir.clone(), false, None, false);
        let until = |done: &dyn Fn(&Update) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done(&next_update(&loader, Duration::from_secs(20))) {
                assert!(Instant::now() < deadline, "not told");
            }
        };
        let shows = |u: &Update, name: &str| matches!(u, Update::Files(f) if f.files.iter().eq([&dir.join(name)]));
        until(&|u| matches!(u, Update::Complete(_)));
        make_anew(&dir);
        fs::write(dir.join("b.bmp"), []).unwrap();
        until(&|u| shows(u, "b.bmp"));
        std::thread::sleep(Duration::from_millis(600));
        fs::rename(dir.join("b.bmp"), dir.join("c.bmp")).unwrap();
        until(&|u| shows(u, "c.bmp"));
    }
    /// (Windows lets a new one be made once nobody has the old one open.)
    pub(crate) fn make_anew(dir: &Path) {
        fs::remove_dir_all(dir).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while fs::create_dir(dir).is_err() {
            assert!(Instant::now() < end, "cannot be made anew");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    #[test]
    fn one_of_several_folders_going_away_and_coming_back_is_told() {
        let parent = tempfile::tempdir().unwrap();
        let [one, two] = ["one", "two"].map(|name| {
            let dir = parent.path().join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("a.bmp"), []).unwrap();
            dir
        });
        let mut loader = FolderLoader::new(|| {});
        loader.start_library(
            vec![(one.clone(), false), (two.clone(), false)],
            None,
            false,
        );
        let until = |done: &dyn Fn(&Update) -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            loop {
                assert!(std::time::Instant::now() < deadline, "not told");
                let update = loader.rx.recv_timeout(Duration::from_secs(20)).unwrap();
                assert!(!matches!(update, Update::FolderGone(_) | Update::Error(_)));
                if done(&update) {
                    return;
                }
            }
        };
        until(&|u| matches!(u, Update::Complete(_)));
        fs::rename(&two, parent.path().join("elsewhere")).unwrap();
        until(&|u| matches!(u, Update::Files(f) if f.files.iter().eq([&one.join("a.bmp")])));
        fs::rename(parent.path().join("elsewhere"), &two).unwrap();
        until(&|u| matches!(u, Update::FolderBack(f) if f == &two));
    }
    #[test]
    fn switching_folders_discards_the_old_index_stream() {
        let first = tempfile::tempdir().unwrap();
        for n in 0..1000 {
            fs::write(first.path().join(format!("{n}.bmp")), []).unwrap();
        }
        let second = tempfile::tempdir().unwrap();
        fs::write(second.path().join("new.bmp"), []).unwrap();
        let mut loader = FolderLoader::new(|| {});
        loader.start(first.path().into(), false, None, false);
        while !matches!(
            loader.rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            Update::Files(_)
        ) {}
        loader.start(second.path().into(), false, None, false);
        loop {
            match loader.rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                Update::Files(paths) => {
                    assert_eq!(paths.files.to_vec(), vec![second.path().join("new.bmp")])
                }
                Update::Keywords(rows) => {
                    assert!(rows.iter().all(|r| r.path.starts_with(second.path())))
                }
                Update::Complete(p) => {
                    assert_eq!(p.total, 1);
                    break;
                }
                Update::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    }
    #[test]
    fn live_watcher_delivers_image_changes_and_ignores_sidecar_only_pixel_updates() {
        let dir = tempfile::tempdir().unwrap();
        changes_arrive_from(dir.path());
        // Longer than the 260 letters that Windows takes as they are.
        let long = dir.path().join("a".repeat(150)).join("b".repeat(150));
        fs::create_dir_all(&long).unwrap();
        changes_arrive_from(&long);
    }
    fn changes_arrive_from(folder: &Path) {
        let path = folder.join("watched.bmp");
        image::RgbImage::from_pixel(8, 12, image::Rgb([30, 40, 50]))
            .save(&path)
            .unwrap();
        let mut loader = FolderLoader::new(|| {});
        loader.start(folder.into(), false, None, false);
        while !matches!(
            loader.rx.recv_timeout(Duration::from_secs(8)).unwrap(),
            Update::Complete(_)
        ) {}
        image::RgbImage::from_pixel(12, 8, image::Rgb([130, 140, 150]))
            .save(&path)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            assert!(Instant::now() < deadline, "image update not delivered");
            if let Update::ImagesChanged(paths) = next_update(&loader, Duration::from_secs(8)) {
                assert!(paths.contains(&path));
                break;
            }
        }
        // Sidecar-only edits do not invalidate expensive decoded image pixels.
        let changes = ChangeInbox::new(Revisions::default(), Arc::new(|| {}));
        changes.record(Ok(notify::Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(metadata::sidecar(&path))));
        assert!(changes.take().dirty.contains(&path));
        assert!(changes.take_pixels().is_none());
    }
    #[test]
    fn images_added_removed_and_renamed_change_the_list_without_listing_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_path_buf();
        fs::write(folder.join("a.bmp"), []).unwrap();
        let mut loader = FolderLoader::new(|| {});
        loader.start(folder.clone(), false, None, false);
        while !matches!(
            loader.rx.recv_timeout(Duration::from_secs(8)).unwrap(),
            Update::Complete(_)
        ) {}
        let scans = || {
            TREE_SCANS
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|m| m.get(&folder).copied())
                .unwrap_or(0)
        };
        let list = |want: &[&str]| {
            let want: Vec<PathBuf> = want.iter().map(|n| folder.join(n)).collect();
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                assert!(Instant::now() < deadline, "list never became {want:?}");
                if let Ok(Update::Files(files)) = loader.rx.recv_timeout(Duration::from_secs(8)) {
                    let mut got = files.files.to_vec();
                    got.sort();
                    if got == want {
                        return;
                    }
                }
            }
        };
        fs::write(folder.join("b.bmp"), []).unwrap();
        list(&["a.bmp", "b.bmp"]);
        fs::rename(folder.join("b.bmp"), folder.join("c.bmp")).unwrap();
        list(&["a.bmp", "c.bmp"]);
        fs::remove_file(folder.join("a.bmp")).unwrap();
        list(&["c.bmp"]);
        // A keyword save stages a temporary file and renames it over the image.
        fs::write(folder.join(".tmpABC123"), []).unwrap();
        fs::rename(folder.join(".tmpABC123"), folder.join("c.bmp")).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(scans(), 0, "no folder listing for image changes");
    }
    #[test]
    fn an_image_moved_away_and_back_at_once_is_listed_again() {
        let outer = tempfile::tempdir().unwrap();
        let folder = outer.path().join("open");
        fs::create_dir_all(&folder).unwrap();
        for name in ["a.png", "b.png"] {
            image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
                .save(folder.join(name))
                .unwrap();
        }
        let a = folder.join("a.png");
        metadata::write(&a, &BTreeSet::from(["sky".into()])).unwrap();
        let mut loader = FolderLoader::new(|| {});
        loader.start(folder.clone(), false, None, false);
        while !matches!(
            loader.rx.recv_timeout(Duration::from_secs(8)).unwrap(),
            Update::Complete(_)
        ) {}
        // The view took it off its list; the move was undone before the
        // folder was looked at.
        loader.dropped(std::slice::from_ref(&a));
        let away = outer.path().join("a.png");
        fs::rename(&a, &away).unwrap();
        fs::rename(&away, &a).unwrap();
        let (mut listed, mut read) = (false, false);
        while !(listed && read) {
            match loader.rx.recv_timeout(Duration::from_secs(8)).unwrap() {
                Update::Files(files) => listed |= files.files.contains(&a),
                Update::Keywords(entries) => {
                    read |= entries
                        .iter()
                        .any(|k| k.path == a && k.tags.contains("sky"));
                }
                _ => {}
            }
        }
    }
    #[test]
    fn an_image_the_view_put_on_the_list_leaves_it_when_it_is_gone_already() {
        let outer = tempfile::tempdir().unwrap();
        let folder = outer.path().join("open");
        fs::create_dir_all(&folder).unwrap();
        for name in ["a.png", "b.png", "c.png"] {
            image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
                .save(folder.join(name))
                .unwrap();
        }
        let mut loader = FolderLoader::new(|| {});
        loader.start(folder.clone(), false, None, false);
        while !matches!(
            loader.rx.recv_timeout(Duration::from_secs(8)).unwrap(),
            Update::Complete(_)
        ) {}
        // Restored, listed by the view, and deleted again before the folder
        // was looked at: it never had it.
        loader.joined(vec![folder.join("gone.png")]);
        loop {
            if let Update::Files(files) = loader.rx.recv_timeout(Duration::from_secs(8)).unwrap() {
                assert_eq!(files.files.len(), 3);
                break;
            }
        }
        // One taken off without a notice (a network drive) does not come
        // back with the next list.
        while !matches!(
            loader.rx.recv_timeout(Duration::from_secs(8)).unwrap(),
            Update::Complete(_)
        ) {}
        let b = folder.join("b.png");
        loader.dropped(std::slice::from_ref(&b));
        loader.changes.as_ref().unwrap().stop();
        fs::remove_file(&b).unwrap();
        loader.joined(vec![folder.join("gone.png")]);
        loop {
            if let Update::Files(files) = loader.rx.recv_timeout(Duration::from_secs(8)).unwrap() {
                assert!(!files.files.contains(&b) && files.files.len() == 2);
                break;
            }
        }
    }
    #[test]
    fn a_folder_of_images_moved_in_joins_the_list() {
        let outer = tempfile::tempdir().unwrap();
        let folder = outer.path().join("open");
        let elsewhere = outer.path().join("elsewhere").join("1");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(folder.join("a.bmp"), []).unwrap();
        fs::write(elsewhere.join("x.bmp"), []).unwrap();
        fs::write(elsewhere.join("y.bmp"), []).unwrap();
        let mut loader = FolderLoader::new(|| {});
        loader.start(folder.clone(), true, None, false);
        while !matches!(
            loader.rx.recv_timeout(Duration::from_secs(8)).unwrap(),
            Update::Complete(_)
        ) {}
        fs::rename(&elsewhere, folder.join("1")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            assert!(
                Instant::now() < deadline,
                "the moved folder's images never arrived"
            );
            if let Ok(Update::Files(files)) = loader.rx.recv_timeout(Duration::from_secs(8)) {
                if files.files.len() == 3 {
                    break;
                }
            }
        }
    }
    #[test]
    fn a_folder_with_a_dot_in_its_name_moved_in_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let moved = dir.path().join("Holiday.2024");
        fs::create_dir_all(&moved).unwrap();
        // Windows reports a folder moved in from elsewhere as an added entry.
        let event = notify::Event::new(EventKind::Create(notify::event::CreateKind::Any))
            .add_path(moved.clone());
        assert!(relevant(&event));
        let ours = notify::Event::new(EventKind::Create(notify::event::CreateKind::Any))
            .add_path(dir.path().join("catalog.sqlite3-wal"));
        assert!(!relevant(&ours));
        // Writing into an unrelated file changes no list.
        let data = notify::Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(dir.path().join("notes.txt"));
        assert!(!relevant(&data));
    }
    #[test]
    fn a_changed_image_set_records_members_and_other_files_ask_for_a_listing() {
        let changes = ChangeInbox::new(Revisions::default(), Arc::new(|| {}));
        let image = PathBuf::from("/photos/new.png");
        changes.record(Ok(notify::Event::new(EventKind::Create(
            notify::event::CreateKind::File,
        ))
        .add_path(image.clone())));
        let taken = changes.take();
        assert!(!taken.rescan && taken.members.contains(&image));
        changes.record(Ok(notify::Event::new(EventKind::Create(
            notify::event::CreateKind::Folder,
        ))
        .add_path(PathBuf::from("/photos/sub"))));
        assert!(changes.take().rescan);
        changes.record(Ok(notify::Event::new(EventKind::Create(
            notify::event::CreateKind::File,
        ))
        .add_path(PathBuf::from("/photos/.tmpXYZ"))));
        assert!(!changes.take().rescan);
    }
    #[test]
    fn live_watcher_refreshes_sidecar_keywords() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("watched.bmp");
        fs::write(&image, b"image").unwrap();
        let mut loader = FolderLoader::new(|| {});
        loader.start(dir.path().into(), false, None, false);
        while !matches!(
            loader.rx.recv_timeout(Duration::from_secs(8)).unwrap(),
            Update::Complete(_)
        ) {}
        fs::write(metadata::sidecar(&image),b"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description xmlns:dc='http://purl.org/dc/elements/1.1/'><dc:subject><rdf:Bag><rdf:li>live</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>").unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            assert!(Instant::now() < deadline, "sidecar update not delivered");
            if let Update::Keywords(rows) = loader.rx.recv_timeout(Duration::from_secs(8)).unwrap()
            {
                if rows
                    .iter()
                    .any(|r| r.path == image && r.tags.contains("live"))
                {
                    break;
                }
            }
        }
        let side = metadata::sidecar(&image);
        let modified = fs::metadata(&side).unwrap().modified().unwrap();
        let bytes = fs::read_to_string(&side)
            .unwrap()
            .replace(">live<", ">next<");
        fs::write(&side, bytes).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&side)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            assert!(
                Instant::now() < deadline,
                "same-size timestamp-preserving update not delivered"
            );
            if let Update::Keywords(rows) = loader.rx.recv_timeout(Duration::from_secs(8)).unwrap()
            {
                if rows
                    .iter()
                    .any(|r| r.path == image && r.tags.contains("next"))
                {
                    break;
                }
            }
        }
        fs::remove_file(metadata::sidecar(&image)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            assert!(Instant::now() < deadline, "sidecar removal not delivered");
            if let Update::Keywords(rows) = loader.rx.recv_timeout(Duration::from_secs(8)).unwrap()
            {
                if rows.iter().any(|r| r.path == image && r.tags.is_empty()) {
                    break;
                }
            }
        }
    }
}
