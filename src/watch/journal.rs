//! Change detection through the optional USN broker service (NTFS change
//! journal), with the folder-time source as the fallback for everything the
//! journal cannot answer: no service, a network or non-NTFS drive, the first
//! run of a folder, a recreated or wrapped journal, or an error.
//!
//! A position (journal id + USN) is kept per watched folder. It is stored only
//! once the images found up to it have been checked (`idle`), so an
//! interrupted pass is read again. While the watcher idles the position also
//! advances, a minute behind the journal, so the next start reads little.
use super::source::{root_fact, CatchUp, Change, ChangeSource, DirectorySource, StateDb};
use crate::{
    model::{self, WatchedFolder},
    usn::protocol::{volume_of, Journal, Request, Response},
};
use anyhow::{anyhow, bail, Result};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Talks to the broker (a fake in tests).
pub trait JournalClient: Send {
    fn journal(&self, volume: &str) -> Result<Journal>;
    fn read(&self, request: &Request) -> Result<Response>;
}
/// The real service, over its named pipe.
pub struct PipeJournal;
impl JournalClient for PipeJournal {
    fn journal(&self, volume: &str) -> Result<Journal> {
        match crate::usn::call(&Request::Journal {
            volume: volume.into(),
        })? {
            Response::Journal(j) => Ok(j),
            Response::Error { message } => bail!("{message}"),
            other => bail!("unexpected answer {other:?}"),
        }
    }
    fn read(&self, request: &Request) -> Result<Response> {
        crate::usn::call(request)
    }
}

/// Changes read per request.
const BATCH: usize = 50_000;
/// `USN_REASON_CLOSE`: the file's handle was closed (its writing ended).
const REASON_CLOSE: u32 = 0x8000_0000;
/// `USN_REASON_FILE_DELETE`, `USN_REASON_RENAME_OLD_NAME`.
const REASON_GONE: u32 = 0x200 | 0x1000;
/// A file still open after this long is handed over anyway.
const OPEN_WAIT: Duration = Duration::from_secs(120);
/// How often the journal is read for live changes.
const LIVE_POLL: Duration = Duration::from_secs(2);
/// How often a folder that lost the journal asks the service again.
const LOST_RETRY: Duration = Duration::from_secs(10);
const LIVE_LOST: &str = "Live changes from the change journal unavailable";
const JOURNAL_LOST: &str = "Change journal unavailable";
/// While idle, the position follows the journal this far behind.
const LAG: Duration = Duration::from_secs(60);

fn position_key(folder: &WatchedFolder) -> String {
    root_fact("usn", folder)
}
/// Where the journal was when a full pass began (after the pass's number):
/// what an interrupted pass had gone through before may have changed since.
fn pass_key(folder: &WatchedFolder) -> String {
    root_fact("usn-pass", folder)
}
fn parse_position(value: &str) -> Option<(u64, i64)> {
    let (id, usn) = value.split_once(':')?;
    Some((id.parse().ok()?, usn.parse().ok()?))
}

pub struct HybridSource {
    folders: Vec<WatchedFolder>,
    directory: DirectorySource,
    client: Box<dyn JournalClient>,
    /// Positions reached by a catch-up, stored when the queue is empty.
    pending: HashMap<String, (u64, i64)>,
    /// Journal ends seen while idle, stored once they are `LAG` old.
    seen: HashMap<String, (u64, i64, Instant)>,
    last_idle: Option<Instant>,
    lag: Duration,
    pub warnings: Vec<String>,
    /// Folders watched live from the journal: volume, journal and position.
    /// Their file events come from the journal (the folder events still
    /// report overflows).
    live: HashMap<usize, (String, u64, i64)>,
    /// Journal changes waiting to settle: folder, gone, closed after writing,
    /// last seen, first seen.
    #[allow(clippy::type_complexity)]
    live_files: HashMap<PathBuf, (usize, bool, bool, Instant, Instant)>,
    open_wait: Duration,
    /// Folders that lost the journal (the service stopped or was being
    /// updated): asked again every `lost_retry`; once it answers, a catch-up
    /// from the stored position makes them live again.
    lost: HashMap<usize, Instant>,
    lost_retry: Duration,
    live_polled: Option<Instant>,
    live_poll: Duration,
    settle: Duration,
}

impl HybridSource {
    pub fn new(folders: &[WatchedFolder], client: Box<dyn JournalClient>) -> Self {
        let directory = DirectorySource::new(folders);
        Self::with(folders, directory, client, LAG)
    }
    pub fn with(
        folders: &[WatchedFolder],
        directory: DirectorySource,
        client: Box<dyn JournalClient>,
        lag: Duration,
    ) -> Self {
        let warnings = directory.warnings.clone();
        Self {
            folders: folders.to_vec(),
            directory,
            client,
            pending: HashMap::new(),
            seen: HashMap::new(),
            last_idle: None,
            lag,
            warnings,
            live: HashMap::new(),
            live_files: HashMap::new(),
            lost: HashMap::new(),
            lost_retry: if cfg!(test) {
                Duration::from_millis(50)
            } else {
                LOST_RETRY
            },
            live_polled: None,
            live_poll: if cfg!(test) {
                Duration::from_millis(20)
            } else {
                LIVE_POLL
            },
            settle: if cfg!(test) {
                Duration::from_millis(40)
            } else {
                super::source::SETTLE
            },
            open_wait: if cfg!(test) {
                Duration::from_millis(400)
            } else {
                OPEN_WAIT
            },
        }
    }
    /// The folder's position: a newer one reached in this session, else the
    /// stored one.
    fn position(&self, folder: &WatchedFolder, state: &StateDb) -> Option<(u64, i64)> {
        let key = position_key(folder);
        self.pending
            .get(&key)
            .copied()
            .or_else(|| state.fact(&key).and_then(|v| parse_position(&v)))
    }
    /// Lists folders as before, and remembers where the journal was before
    /// the listing (changes made during it are read next time).
    fn by_folders(
        &mut self,
        root: usize,
        folder: &WatchedFolder,
        deep: bool,
        state: &StateDb,
        out: &mut Vec<Change>,
        volume: Option<&str>,
    ) -> Result<CatchUp> {
        let journal = volume.and_then(|v| self.client.journal(v).ok());
        if let Some(pass) = deep.then(|| state.pass(folder)).flatten() {
            self.resume_pass(root, folder, pass, state, out, volume, journal.as_ref());
        }
        let stats = self.directory.catch_up(root, folder, deep, state, out)?;
        if let (Some(j), Some(volume)) = (journal, volume) {
            self.pending
                .insert(position_key(folder), (j.journal_id, j.next_usn));
            // Live from here on (changes during the listing are read again).
            self.live
                .insert(root, (volume.to_string(), j.journal_id, j.next_usn));
        }
        Ok(stats)
    }
    /// A full pass begins, or one interrupted before goes on: then the
    /// images changed since it began are checked too (folder times do not
    /// show edits in place), or without the journal's answer every folder.
    #[allow(clippy::too_many_arguments)]
    fn resume_pass(
        &mut self,
        root: usize,
        folder: &WatchedFolder,
        pass: u64,
        state: &StateDb,
        out: &mut Vec<Change>,
        volume: Option<&str>,
        journal: Option<&Journal>,
    ) {
        let key = pass_key(folder);
        let began = state.fact(&key).and_then(|v| {
            let (number, position) = v.split_once('|')?;
            (number.parse() == Ok(pass)).then(|| parse_position(position))?
        });
        let (Some(volume), Some(journal)) = (volume, journal) else {
            return;
        };
        let changed =
            began.and_then(|(id, from)| self.read_since(folder, volume, id, from).ok().flatten());
        match changed {
            Some((_, images, _)) => out.extend(images.into_iter().map(|(path, removed, _)| {
                if removed && !model::is_there(&path) {
                    Change::Removed { root, path }
                } else {
                    Change::File { root, path }
                }
            })),
            None => {
                let _ = state.restart_pass(folder);
                let _ = state.set_fact(
                    &key,
                    &format!("{pass}|{}:{}", journal.journal_id, journal.next_usn),
                );
            }
        }
    }
    /// The folder's image changes in the journal since `from`: the new
    /// position, the images (and whether each is gone), and whether folders
    /// changed. `None`: the journal was recreated or wrapped.
    #[allow(clippy::type_complexity)]
    fn read_since(
        &self,
        folder: &WatchedFolder,
        volume: &str,
        journal_id: u64,
        from: i64,
    ) -> Result<Option<(i64, Vec<(PathBuf, bool, bool)>, bool)>> {
        // The service answers with full long names (`C:\Users\runneradmin`,
        // not `RUNNER~1`): compare in that form, ignoring case.
        let base = canonical(&folder.path);
        let base_lower = base.to_lowercase();
        let mut position = from;
        let mut images = vec![];
        let mut folders_changed = false;
        loop {
            let response = self.client.read(&Request::Read {
                volume: volume.into(),
                journal_id,
                from_usn: position,
                roots: vec![base.clone()],
                max: BATCH,
            })?;
            let (next, changes, more) = match response {
                Response::Read { reset: true, .. } => return Ok(None),
                Response::Read {
                    next_usn,
                    changes,
                    more,
                    ..
                } => (next_usn, changes, more),
                Response::Error { message } => return Err(anyhow!("{message}")),
                other => bail!("unexpected answer {other:?}"),
            };
            for change in changes {
                let path = PathBuf::from(&change.path);
                // Without subfolders only the folder's own files count.
                let parent = path.parent().map(|p| p.to_string_lossy().to_lowercase());
                if !folder.subfolders
                    && parent.as_deref() != Some(base_lower.trim_end_matches('\\'))
                    && !(change.dir && change.path.to_lowercase() == base_lower)
                {
                    continue;
                }
                if change.dir {
                    folders_changed = true;
                    continue;
                }
                let image = sidecar_image(&path).unwrap_or(path);
                if !model::supported(&image) {
                    continue;
                }
                // (Looked for by its very name when it is told on.)
                let removed = change.removed || change.reasons & REASON_GONE != 0;
                images.push((image, removed, change.reasons & REASON_CLOSE != 0));
            }
            position = next;
            if !more {
                break;
            }
        }
        Ok(Some((position, images, folders_changed)))
    }
    fn by_journal(
        &mut self,
        root: usize,
        folder: &WatchedFolder,
        volume: &str,
        (journal_id, from): (u64, i64),
        state: &StateDb,
        out: &mut Vec<Change>,
    ) -> Result<Option<CatchUp>> {
        let started = Instant::now();
        let Some((position, images, folders_changed)) =
            self.read_since(folder, volume, journal_id, from)?
        else {
            return Ok(None);
        };
        let changed = images.len();
        for (image, removed, _) in images {
            out.push(if removed && !model::is_there(&image) {
                Change::Removed { root, path: image }
            } else {
                Change::File { root, path: image }
            });
        }
        // New, renamed or removed folders: the folder-time check lists
        // exactly those (it skips everything unchanged).
        let mut missed = 0;
        if folders_changed {
            missed = self
                .directory
                .catch_up(root, folder, false, state, out)?
                .missed;
        }
        self.pending
            .insert(position_key(folder), (journal_id, position));
        self.live
            .insert(root, (volume.to_string(), journal_id, position));
        Ok(Some(CatchUp {
            deep: false,
            folders: 0,
            changed,
            ms: started.elapsed().as_millis() as u64,
            journal: 1,
            missed,
        }))
    }
    /// Folders that lost the journal: when the service answers again, a
    /// catch-up reads what changed meanwhile and makes them live again.
    fn retry_lost(&mut self, out: &mut Vec<Change>) {
        let due: Vec<usize> = self
            .lost
            .iter()
            .filter(|(_, at)| at.elapsed() >= self.lost_retry)
            .map(|(root, _)| *root)
            .collect();
        for root in due {
            let volume = self
                .folders
                .get(root)
                .and_then(|folder| volume_of(&folder.path.to_string_lossy()));
            let Some(volume) = volume else {
                self.lost.remove(&root);
                continue;
            };
            if self.client.journal(&volume).is_ok() {
                self.lost.remove(&root);
                out.push(Change::Rescan { root });
            } else {
                self.lost.insert(root, Instant::now());
            }
        }
        if self.lost.is_empty() {
            self.warnings
                .retain(|w| !w.starts_with(LIVE_LOST) && !w.starts_with(JOURNAL_LOST));
        }
    }
    /// Work of the source below; its warnings are shown among those here.
    fn of_the_directory<T>(&mut self, work: impl FnOnce(&mut DirectorySource) -> T) -> T {
        let old = self.directory.warnings.clone();
        let done = work(&mut self.directory);
        let now = &self.directory.warnings;
        self.warnings
            .retain(|w| !old.contains(w) || now.contains(w));
        for w in now {
            if !self.warnings.contains(w) {
                self.warnings.push(w.clone());
            }
        }
        done
    }
    /// Live changes from the journal (polled every `live_poll`), handed over
    /// once they have settled like the folder events. A folder that cannot
    /// be read this way goes back to the folder events.
    fn poll_live(&mut self, out: &mut Vec<Change>) {
        if self
            .live_polled
            .is_some_and(|t| t.elapsed() < self.live_poll)
        {
            return;
        }
        self.live_polled = Some(Instant::now());
        self.retry_lost(out);
        for (root, (volume, journal_id, from)) in self.live.clone() {
            let Some(folder) = self.folders.get(root).cloned() else {
                continue;
            };
            match self.read_since(&folder, &volume, journal_id, from) {
                Ok(Some((next, images, folders_changed))) => {
                    self.live.insert(root, (volume, journal_id, next));
                    let now = Instant::now();
                    for (image, removed, closed) in images {
                        let first = self
                            .live_files
                            .get(&image)
                            .map_or(now, |&(_, _, _, _, first)| first);
                        self.live_files
                            .insert(image, (root, removed, closed, now, first));
                    }
                    if folders_changed {
                        out.push(Change::Rescan { root });
                    }
                }
                Ok(None) => {
                    // Recreated or wrapped: the catch-up starts it again.
                    self.live.remove(&root);
                    out.push(Change::Rescan { root });
                }
                Err(e) => {
                    self.live.remove(&root);
                    self.lost.insert(root, Instant::now());
                    let warning = format!(
                        "{LIVE_LOST} ({e:#}); file events are used until the service answers again"
                    );
                    if !self.warnings.contains(&warning) {
                        self.warnings.push(warning);
                    }
                }
            }
        }
        // The journal writes a file's record when the writing starts and when
        // it is closed, nothing in between: a long copy waits for its close
        // (at most `OPEN_WAIT`).
        let settled: Vec<PathBuf> = self
            .live_files
            .iter()
            .filter(|(_, (_, removed, closed, at, first))| {
                at.elapsed() >= self.settle
                    && (*closed || *removed || first.elapsed() >= self.open_wait)
            })
            .map(|(path, _)| path.clone())
            .collect();
        for path in settled {
            let (root, removed, ..) = self.live_files.remove(&path).unwrap();
            out.push(if removed && !model::is_there(&path) {
                Change::Removed { root, path }
            } else {
                Change::File { root, path }
            });
        }
    }
}

/// The folder's full path as Windows reports it (without the `\\?\` prefix).
fn canonical(path: &Path) -> String {
    let text = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned());
    match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    }
}

fn sidecar_image(path: &Path) -> Option<PathBuf> {
    let is_xmp = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xmp"));
    is_xmp
        .then(|| path.with_extension(""))
        .filter(|p| model::supported(p))
}

impl ChangeSource for HybridSource {
    fn catch_up(
        &mut self,
        root: usize,
        folder: &WatchedFolder,
        deep: bool,
        state: &StateDb,
        out: &mut Vec<Change>,
    ) -> Result<CatchUp> {
        let drive = volume_of(&folder.path.to_string_lossy());
        let Some(volume) = drive.clone().filter(|_| !deep) else {
            return self.by_folders(root, folder, deep, state, out, drive.as_deref());
        };
        let Some(position) = self.position(folder, state) else {
            // First run of this folder: list it and start the journal here.
            return self.by_folders(root, folder, false, state, out, Some(&volume));
        };
        let mut found = vec![];
        match self.by_journal(root, folder, &volume, position, state, &mut found) {
            Ok(Some(stats)) => {
                out.extend(found);
                Ok(stats)
            }
            // Recreated or wrapped journal: everything is checked once.
            Ok(None) => {
                let _ = state.restart_pass(folder);
                self.by_folders(root, folder, true, state, out, Some(&volume))
            }
            Err(e) => {
                self.lost.insert(root, Instant::now());
                let warning = format!(
                    "{JOURNAL_LOST} ({e:#}); folders are listed until the service answers again"
                );
                if !self.warnings.contains(&warning) {
                    self.warnings.push(warning);
                }
                self.directory.catch_up(root, folder, false, state, out)
            }
        }
    }
    fn take_live(&mut self) -> Vec<Change> {
        let mut out = self.of_the_directory(|directory| directory.take_live());
        if !self.live.is_empty() {
            // Folders read live from the journal: their file events come
            // from it (rescans after lost events stay).
            out.retain(|change| match change {
                Change::File { root, .. } | Change::Removed { root, .. } => {
                    !self.live.contains_key(root)
                }
                _ => true,
            });
        }
        self.poll_live(&mut out);
        out
    }
    fn unsettled(&mut self) -> Vec<(usize, PathBuf)> {
        // Those live from the journal are after the position stored.
        let mut left = self.directory.unsettled();
        left.retain(|(root, _)| !self.live.contains_key(root));
        left
    }
    fn wait(&self, timeout: Duration) {
        let timeout = if self.live.is_empty() && self.live_files.is_empty() && self.lost.is_empty()
        {
            timeout
        } else {
            timeout.min(self.live_poll)
        };
        self.directory.wait(timeout)
    }
    fn daily_deep(&self, folder: &WatchedFolder, state: &StateDb) -> bool {
        // A continuous journal sees edits in place too; folders without a
        // journal position still get the daily full check.
        self.position(folder, state).is_none()
    }
    fn idle(&mut self, state: &StateDb) {
        for (key, position) in self.pending.drain() {
            let _ = state.set_fact(&key, &format!("{}:{}", position.0, position.1));
        }
        // Follow the journal while idle, a minute behind: anything older
        // has had time to be noticed live and checked (not while a change
        // still waits to settle).
        if !self.live_files.is_empty() {
            return;
        }
        let every = self.lag.min(Duration::from_secs(10));
        if self.last_idle.is_some_and(|t| t.elapsed() < every) {
            return;
        }
        self.last_idle = Some(Instant::now());
        for folder in self.folders.clone() {
            let key = position_key(&folder);
            let Some(stored) = state.fact(&key).and_then(|v| parse_position(&v)) else {
                continue;
            };
            let Some(volume) = volume_of(&folder.path.to_string_lossy()) else {
                continue;
            };
            let Ok(journal) = self.client.journal(&volume) else {
                continue;
            };
            if journal.journal_id != stored.0 {
                self.seen.remove(&key);
                continue;
            }
            match self.seen.get(&key) {
                Some(&(id, usn, at)) if at.elapsed() >= self.lag => {
                    if id == stored.0 && usn > stored.1 {
                        let _ = state.set_fact(&key, &format!("{id}:{usn}"));
                    }
                    self.seen
                        .insert(key, (journal.journal_id, journal.next_usn, Instant::now()));
                }
                Some(_) => {}
                None => {
                    self.seen
                        .insert(key, (journal.journal_id, journal.next_usn, Instant::now()));
                }
            }
        }
    }
    fn missed(&mut self, root: usize, state: &StateDb) {
        let Some(folder) = self.folders.get(root) else {
            return;
        };
        let key = position_key(folder);
        self.pending.remove(&key);
        self.seen.remove(&key);
        self.live.remove(&root);
        let _ = state.remove_fact(&key);
    }
    fn rewatch(&mut self, root: usize) {
        self.of_the_directory(|directory| directory.rewatch(root))
    }
    fn warnings(&self) -> Vec<String> {
        self.warnings.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usn::protocol::Change as UsnChange;
    use std::sync::{Arc, Mutex};

    /// A journal whose changes the test sets; counts reads.
    #[derive(Clone, Default)]
    struct Fake {
        inner: Arc<Mutex<FakeState>>,
    }
    #[derive(Default)]
    struct FakeState {
        id: u64,
        next: i64,
        changes: Vec<UsnChange>,
        reset: bool,
        down: bool,
        reads: usize,
    }
    impl JournalClient for Fake {
        fn journal(&self, volume: &str) -> Result<Journal> {
            let s = self.inner.lock().unwrap();
            if s.down {
                bail!("not reachable");
            }
            Ok(Journal {
                volume: volume.into(),
                journal_id: s.id,
                first_usn: 0,
                next_usn: s.next,
                max_size: 32 << 20,
            })
        }
        fn read(&self, request: &Request) -> Result<Response> {
            let mut s = self.inner.lock().unwrap();
            if s.down {
                bail!("not reachable");
            }
            s.reads += 1;
            let Request::Read { journal_id, .. } = request else {
                bail!("unexpected")
            };
            Ok(Response::Read {
                next_usn: s.next,
                changes: std::mem::take(&mut s.changes),
                more: false,
                reset: s.reset || *journal_id != s.id,
            })
        }
    }

    #[test]
    fn positions_parse_and_keys_differ_by_subfolder_setting() {
        assert_eq!(parse_position("7:1024"), Some((7, 1024)));
        assert_eq!(parse_position("x"), None);
        let a = WatchedFolder {
            path: "D:\\P".into(),
            subfolders: true,
            ..Default::default()
        };
        let b = WatchedFolder {
            subfolders: false,
            ..a.clone()
        };
        assert_ne!(position_key(&a), position_key(&b));
    }

    #[test]
    fn live_changes_come_from_the_journal_once_settled() {
        let tmp = tempfile::tempdir().unwrap();
        let state = StateDb::open(&tmp.path().join("state.sqlite3")).unwrap();
        let folder = WatchedFolder {
            path: PathBuf::from(r"Q:\Photos"),
            subfolders: true,
            ..Default::default()
        };
        let fake = Fake::default();
        {
            let mut s = fake.inner.lock().unwrap();
            s.id = 7;
            s.next = 1000;
        }
        let mut source = HybridSource::with(
            std::slice::from_ref(&folder),
            DirectorySource::new(&[]),
            Box::new(fake.clone()),
            Duration::from_millis(30),
        );
        state.set_fact(&position_key(&folder), "7:900").unwrap();
        source
            .catch_up(0, &folder, false, &state, &mut vec![])
            .unwrap();
        // A new image after the catch-up: polled live, handed over settled.
        {
            let mut s = fake.inner.lock().unwrap();
            s.next = 1100;
            s.changes = vec![
                UsnChange {
                    path: r"Q:\Photos\live.jpg".into(),
                    reasons: 0x100 | REASON_CLOSE,
                    dir: false,
                    removed: false,
                },
                // Still being written: waits for its close.
                UsnChange {
                    path: r"Q:\Photos\copying.jpg".into(),
                    reasons: 0x100,
                    dir: false,
                    removed: false,
                },
            ];
        }
        let want = Change::File {
            root: 0,
            path: PathBuf::from(r"Q:\Photos\live.jpg"),
        };
        let mut first = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        let started = Instant::now();
        loop {
            assert!(Instant::now() < deadline, "live change never handed over");
            let live = source.take_live();
            if live.contains(&want) {
                first.get_or_insert(started.elapsed());
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            first.unwrap() >= Duration::from_millis(40),
            "handed over before settling"
        );
        let copying = Change::File {
            root: 0,
            path: PathBuf::from(r"Q:\Photos\copying.jpg"),
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!source.take_live().contains(&copying), "an open file waits");
        // Its close arrives: handed over once settled.
        fake.inner.lock().unwrap().changes = vec![UsnChange {
            path: r"Q:\Photos\copying.jpg".into(),
            reasons: REASON_CLOSE,
            dir: false,
            removed: false,
        }];
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline, "closed file never handed over");
            if source.take_live().contains(&copying) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // The service stops: a warning, and the folder events take over.
        fake.inner.lock().unwrap().down = true;
        std::thread::sleep(Duration::from_millis(30));
        source.take_live();
        assert!(source
            .warnings()
            .iter()
            .any(|w| w.contains("Live changes from the change journal unavailable")));
        assert!(source.live.is_empty());
        // The service answers again (an update finished): a catch-up makes
        // the folder live again and the warning goes.
        fake.inner.lock().unwrap().down = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline, "the journal never came back");
            if source.take_live().contains(&Change::Rescan { root: 0 }) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(source.warnings().is_empty());
        source
            .catch_up(0, &folder, false, &state, &mut vec![])
            .unwrap();
        assert!(source.live.contains_key(&0));
    }
    /// The journal logic on a drive-letter path, with the folder listing
    /// replaced by the fake's answers (works on every platform).
    #[test]
    fn journal_changes_map_to_images_and_positions_wait_for_idle() {
        let tmp = tempfile::tempdir().unwrap();
        let state = StateDb::open(&tmp.path().join("state.sqlite3")).unwrap();
        let folder = WatchedFolder {
            path: PathBuf::from(r"Q:\Photos"),
            subfolders: true,
            ..Default::default()
        };
        let fake = Fake::default();
        {
            let mut s = fake.inner.lock().unwrap();
            s.id = 7;
            s.next = 1000;
        }
        let mut source = HybridSource::with(
            std::slice::from_ref(&folder),
            DirectorySource::new(&[]),
            Box::new(fake.clone()),
            Duration::from_millis(30),
        );
        // A stored position: the journal is read instead of listing.
        state.set_fact(&position_key(&folder), "7:500").unwrap();
        {
            let mut s = fake.inner.lock().unwrap();
            s.next = 1200;
            s.changes = vec![
                UsnChange {
                    path: r"Q:\Photos\new.jpg".into(),
                    reasons: 0x100,
                    dir: false,
                    removed: false,
                },
                UsnChange {
                    path: r"Q:\Photos\notes.txt".into(),
                    reasons: 0x100,
                    dir: false,
                    removed: false,
                },
                UsnChange {
                    path: r"Q:\Photos\gone.png".into(),
                    reasons: 0x200,
                    dir: false,
                    removed: true,
                },
                UsnChange {
                    path: r"Q:\Photos\old.jpg.xmp".into(),
                    reasons: 0x1,
                    dir: false,
                    removed: false,
                },
            ];
        }
        let mut out = vec![];
        let stats = source
            .catch_up(0, &folder, false, &state, &mut out)
            .unwrap();
        assert_eq!((stats.journal, stats.changed, stats.folders), (1, 3, 0));
        assert!(out.contains(&Change::File {
            root: 0,
            path: PathBuf::from(r"Q:\Photos\new.jpg")
        }));
        assert!(out.contains(&Change::Removed {
            root: 0,
            path: PathBuf::from(r"Q:\Photos\gone.png")
        }));
        assert!(out.contains(&Change::File {
            root: 0,
            path: PathBuf::from(r"Q:\Photos\old.jpg")
        }));
        // Not stored until the images were checked (the engine idles).
        assert_eq!(state.fact(&position_key(&folder)).as_deref(), Some("7:500"));
        assert!(!source.daily_deep(&folder, &state));
        source.idle(&state);
        assert_eq!(
            state.fact(&position_key(&folder)).as_deref(),
            Some("7:1200")
        );
        // Idle follows the journal a lag behind: an end seen now is stored
        // once it is older than the lag.
        fake.inner.lock().unwrap().next = 1500;
        source.idle(&state);
        std::thread::sleep(Duration::from_millis(60));
        source.idle(&state);
        assert_eq!(
            state.fact(&position_key(&folder)).as_deref(),
            Some("7:1200")
        );
        std::thread::sleep(Duration::from_millis(60));
        source.idle(&state);
        assert_eq!(
            state.fact(&position_key(&folder)).as_deref(),
            Some("7:1500")
        );
        // A recreated journal: the folder is checked in full (the listing of
        // a missing Q: drive fails, which is reported).
        fake.inner.lock().unwrap().id = 8;
        let mut out = vec![];
        assert!(source
            .catch_up(0, &folder, false, &state, &mut out)
            .is_err());
        // Service gone: a warning, and the listing is used.
        fake.inner.lock().unwrap().down = true;
        state.set_fact(&position_key(&folder), "8:1").unwrap();
        let _ = source.catch_up(0, &folder, false, &state, &mut vec![]);
        assert!(source
            .warnings()
            .iter()
            .any(|w| w.contains("Change journal unavailable")));
    }
}
