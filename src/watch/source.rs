//! Where the watcher learns about changes. `DirectorySource` works on any
//! file system without extra rights: a catch-up pass compares each folder's
//! modification time with the stored one (a folder's time changes whenever a
//! file is created, deleted or renamed in it, so unchanged folders are not
//! listed at all), and live notifications cover the time in between. A USN
//! journal source can implement the same trait later.
use crate::{
    folder::{watch_ended, WatchAgain},
    model::{self, WatchedFolder},
};
use anyhow::{Context, Result};
use notify::{event::ModifyKind, EventKind, RecursiveMode, Watcher};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Something the engine must look at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A folder whose images must be checked; its stamp and subfolders are
    /// stored only after that, so an interrupted pass is repeated.
    Folder {
        root: usize,
        dir: PathBuf,
        stamp: String,
        subdirs: Vec<PathBuf>,
    },
    File {
        root: usize,
        path: PathBuf,
    },
    Removed {
        root: usize,
        path: PathBuf,
    },
    /// Live notifications were lost: catch up this root again.
    Rescan {
        root: usize,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CatchUp {
    pub deep: bool,
    pub folders: usize,
    pub changed: usize,
    pub ms: u64,
    /// Watched folders answered from the NTFS change journal.
    pub journal: usize,
    /// Folders that are there but could not be listed.
    pub missed: usize,
}

pub trait ChangeSource: Send {
    /// Folders (or files) that changed since the stored state; all of them
    /// with `deep` (but those an interrupted full pass, `StateDb::pass`,
    /// already went through).
    fn catch_up(
        &mut self,
        root: usize,
        folder: &WatchedFolder,
        deep: bool,
        state: &StateDb,
        out: &mut Vec<Change>,
    ) -> Result<CatchUp>;
    /// Live changes that have settled (a file being copied is reported once
    /// it has been quiet for a moment).
    fn take_live(&mut self) -> Vec<Change>;
    /// At the end: images changed too late to be handed over, unless the next
    /// start is told of them anyway.
    fn unsettled(&mut self) -> Vec<(usize, PathBuf)> {
        vec![]
    }
    /// Sleep until a live change may be due, at most `timeout`.
    fn wait(&self, timeout: Duration);
    /// Whether the daily full check is needed for this folder (a continuous
    /// change journal sees in-place edits, folder times do not).
    fn daily_deep(&self, _folder: &WatchedFolder, _state: &StateDb) -> bool {
        true
    }
    /// The queue is empty: everything found so far has been checked.
    fn idle(&mut self, _state: &StateDb) {}
    /// Part of a watched folder could not be checked: its next catch-up must
    /// compare the folders themselves.
    fn missed(&mut self, _root: usize, _state: &StateDb) {}
    /// Starts the live notifications of a watched folder again (it was away:
    /// a drive plugged in, a network share back).
    fn rewatch(&mut self, _root: usize) {}
    fn warnings(&self) -> Vec<String> {
        vec![]
    }
}

/// Folder stamps and subfolders from the last completed pass, plus small
/// key/value facts (when each watched folder last had a full pass).
pub struct StateDb {
    connection: Connection,
}
/// A folder's row: its stamp, subfolders and the full pass that last went
/// through it (0: none).
type FolderRow = (String, Vec<PathBuf>, u64);
/// The name of a fact of one watched folder.
pub fn root_fact(kind: &str, folder: &WatchedFolder) -> String {
    format!(
        "{kind}:{}:{}",
        if folder.subfolders { '+' } else { '-' },
        folder.path.display()
    )
}
fn key(path: &Path) -> Vec<u8> {
    path.as_os_str().as_encoded_bytes().to_vec()
}
/// State is kept per watched folder and subfolder setting: turning
/// subfolders on must not reuse a pass that never looked at them.
fn root_key(folder: &WatchedFolder) -> Vec<u8> {
    let mut key = key(&folder.path);
    key.extend_from_slice(if folder.subfolders { b"\0+" } else { b"\0-" });
    key
}
fn path_of(bytes: Vec<u8>) -> PathBuf {
    // SAFETY: the bytes were produced by `as_encoded_bytes` on this platform.
    unsafe { std::ffi::OsString::from_encoded_bytes_unchecked(bytes) }.into()
}
impl StateDb {
    /// Opens the watcher's state; a damaged file (copied while the
    /// background watcher was writing it, a crash) is removed and started
    /// anew: the next check lists the folders once.
    pub fn open(path: &Path) -> Result<Self> {
        // Only a finding of damage: a check that could not run (another
        // NoirView process busy with the file) opens it as it is.
        let sound = Self::open_as_is(path).and_then(|db| {
            anyhow::ensure!(
                crate::catalog::damage_found(&db.connection) != Some(true),
                "damaged"
            );
            Ok(db)
        });
        match sound {
            Ok(db) => Ok(db),
            Err(e)
                if {
                    let text = format!("{e:#}");
                    text.contains("damaged")
                        || text.contains("malformed")
                        || text.contains("not a database")
                } =>
            {
                for suffix in ["", "-wal", "-shm"] {
                    let mut name = path.as_os_str().to_owned();
                    name.push(suffix);
                    match std::fs::remove_file(PathBuf::from(name)) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e).context("The watcher state is damaged"),
                    }
                }
                Self::open_as_is(path)
            }
            Err(e) => Err(e),
        }
    }
    fn open_as_is(path: &Path) -> Result<Self> {
        crate::state::along_with_others(|| Self::open_once(path))
    }
    fn open_once(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path).context("Cannot open the watcher state")?;
        connection.busy_timeout(Duration::from_secs(2))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
            CREATE TABLE IF NOT EXISTS folders (
                root BLOB NOT NULL, path BLOB NOT NULL, stamp TEXT NOT NULL, subdirs TEXT NOT NULL,
                PRIMARY KEY(root, path)) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS facts (name TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        let has_pass: bool = connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('folders') WHERE name='pass'",
            [],
            |r| r.get::<_, i64>(0).map(|n| n > 0),
        )?;
        if !has_pass {
            connection
                .execute_batch("ALTER TABLE folders ADD COLUMN pass INTEGER NOT NULL DEFAULT 0;")?;
        }
        Ok(Self { connection })
    }
    pub fn folder(&self, root: &WatchedFolder, dir: &Path) -> Result<Option<FolderRow>> {
        let row = self
            .connection
            .prepare_cached("SELECT stamp, subdirs, pass FROM folders WHERE root=?1 AND path=?2")?
            .query_row(params![root_key(root), key(dir)], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?.max(0) as u64,
                ))
            })
            .optional()?;
        row.map(|(stamp, subdirs, pass)| {
            let subdirs: Vec<Vec<u8>> = serde_json::from_str(&subdirs)?;
            Ok((stamp, subdirs.into_iter().map(path_of).collect(), pass))
        })
        .transpose()
    }
    /// The folder is checked again at the next catch-up.
    pub fn forget_folder(&self, root: &WatchedFolder, dir: &Path) -> Result<()> {
        self.connection.execute(
            "DELETE FROM folders WHERE root=?1 AND path=?2",
            params![root_key(root), key(dir)],
        )?;
        Ok(())
    }
    /// The full pass of a watched folder going on (or interrupted), if any:
    /// its number, the second it began.
    pub fn pass(&self, root: &WatchedFolder) -> Option<u64> {
        let value = self.fact(&root_fact("pass", root))?;
        value.split('|').next()?.parse().ok()
    }
    /// The pass going on goes through every folder again.
    pub fn restart_pass(&self, root: &WatchedFolder) -> Result<()> {
        self.connection.execute(
            "UPDATE folders SET pass=0 WHERE root=?1",
            params![root_key(root)],
        )?;
        Ok(())
    }
    pub fn set_folder(
        &self,
        root: &WatchedFolder,
        dir: &Path,
        stamp: &str,
        subdirs: &[PathBuf],
        pass: u64,
    ) -> Result<()> {
        let subdirs: Vec<Vec<u8>> = subdirs.iter().map(|p| key(p)).collect();
        self.connection.execute(
            "INSERT INTO folders(root,path,stamp,subdirs,pass) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(root,path) DO UPDATE SET stamp=excluded.stamp, subdirs=excluded.subdirs, pass=excluded.pass",
            params![
                root_key(root),
                key(dir),
                stamp,
                serde_json::to_string(&subdirs)?,
                pass as i64
            ],
        )?;
        Ok(())
    }
    /// Forget folders of a root that no longer exist.
    pub fn retain_folders(&self, root: &WatchedFolder, keep: &HashSet<PathBuf>) -> Result<()> {
        let mut query = self
            .connection
            .prepare_cached("SELECT path FROM folders WHERE root=?1")?;
        let stale: Vec<Vec<u8>> = query
            .query_map(params![root_key(root)], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<Vec<u8>>>>()?
            .into_iter()
            .filter(|p| !keep.contains(&path_of(p.clone())))
            .collect();
        for path in stale {
            self.connection.execute(
                "DELETE FROM folders WHERE root=?1 AND path=?2",
                params![root_key(root), path],
            )?;
        }
        Ok(())
    }
    pub fn fact(&self, name: &str) -> Option<String> {
        self.connection
            .query_row("SELECT value FROM facts WHERE name=?1", [name], |r| {
                r.get(0)
            })
            .ok()
    }
    pub fn set_fact(&self, name: &str, value: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO facts(name,value) VALUES(?1,?2) ON CONFLICT(name) DO UPDATE SET value=excluded.value",
            params![name, value],
        )?;
        Ok(())
    }
    pub fn remove_fact(&self, name: &str) -> Result<()> {
        self.connection
            .execute("DELETE FROM facts WHERE name=?1", params![name])?;
        Ok(())
    }
}

/// A folder's modification time, the part of its state that changes when
/// entries are added, removed or renamed.
pub fn folder_stamp(dir: &Path) -> Option<String> {
    let modified = std::fs::metadata(dir).ok()?.modified().ok()?;
    Some(match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos().to_string(),
        Err(e) => format!("-{}", e.duration().as_nanos()),
    })
}
/// Supported images and subfolders directly in `dir`.
pub fn list(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut files = vec![];
    let mut dirs = vec![];
    for entry in std::fs::read_dir(dir).with_context(|| format!("Cannot list {}", dir.display()))? {
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            dirs.push(path);
        } else if kind.is_file() && model::supported(&path) {
            files.push(path);
        }
    }
    files.sort();
    dirs.sort();
    Ok((files, dirs))
}

/// Live notifications waiting to settle.
#[derive(Default)]
struct Inbox {
    files: HashMap<PathBuf, Instant>,
    removed: HashSet<PathBuf>,
    rescan: HashSet<usize>,
    /// Watched folders whose notifications ended by themselves.
    ended: HashSet<usize>,
}
/// A file is handed over once no event has touched it for this long, so a
/// copy in progress is not read half-written.
pub const SETTLE: Duration = Duration::from_secs(2);

pub struct DirectorySource {
    roots: Vec<WatchedFolder>,
    inbox: Arc<(Mutex<Inbox>, Condvar)>,
    /// Each watched folder's notifications (none: they could not be started).
    watchers: Vec<Option<notify::RecommendedWatcher>>,
    again: Vec<WatchAgain>,
    pub warnings: Vec<String>,
    settle: Duration,
}
fn root_of(roots: &[WatchedFolder], path: &Path) -> Option<usize> {
    roots
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            path.starts_with(&r.path)
                && (r.subfolders || path.parent() == Some(r.path.as_path()) || path == r.path)
        })
        .max_by_key(|(_, r)| r.path.as_os_str().len())
        .map(|(i, _)| i)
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
impl DirectorySource {
    pub fn new(roots: &[WatchedFolder]) -> Self {
        Self::with_settle(roots, SETTLE)
    }
    pub fn with_settle(roots: &[WatchedFolder], settle: Duration) -> Self {
        let mut source = Self {
            roots: roots.to_vec(),
            inbox: Arc::default(),
            watchers: roots.iter().map(|_| None).collect(),
            again: roots.iter().map(|_| WatchAgain::default()).collect(),
            warnings: vec![],
            settle,
        };
        for i in 0..roots.len() {
            source.rewatch(i);
        }
        source
    }
    fn watch(&self, i: usize) -> notify::Result<notify::RecommendedWatcher> {
        let root = &self.roots[i];
        let shared = self.inbox.clone();
        let all = self.roots.clone();
        let path = model::long_path(&root.path);
        let folder = [root.path.clone()];
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let event = model::plain_event(event, &folder);
            let (lock, wake) = &*shared;
            let ended = watch_ended(&event, &folder);
            if ended {
                lock.lock().unwrap().ended.insert(i);
            }
            let event = match event {
                Ok(event) if !event.need_rescan() => event,
                _ => {
                    lock.lock().unwrap().rescan.insert(i);
                    wake.notify_all();
                    return;
                }
            };
            if event.kind.is_access()
                || matches!(event.kind, EventKind::Modify(ModifyKind::Metadata(_)))
            {
                return;
            }
            let removed = matches!(
                event.kind,
                EventKind::Remove(_)
                    | EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::From))
            );
            // The drive is asked before the lock is taken: it may be asleep.
            let mut files = vec![];
            let mut folders = vec![];
            for path in &event.paths {
                let path = sidecar_image(path).unwrap_or_else(|| path.clone());
                let Some(r) = root_of(&all, &path) else {
                    continue;
                };
                // (A folder can have a name like an image's.)
                let folder = path.is_dir();
                if model::supported(&path) && !folder {
                    let gone = removed && !model::is_there(&path);
                    files.push((path, gone));
                } else if folder
                    || matches!(
                        event.kind,
                        EventKind::Create(notify::event::CreateKind::Folder)
                    )
                    || (removed && path.extension().is_none() && !model::is_temporary(&path))
                {
                    // A folder appeared, left or was renamed: its images
                    // are found by catching up on the root.
                    folders.push(r);
                }
            }
            folders.extend(ended.then_some(i));
            let mut inbox = lock.lock().unwrap();
            for (path, gone) in files {
                if gone {
                    inbox.files.remove(&path);
                    inbox.removed.insert(path);
                } else {
                    inbox.removed.remove(&path);
                    inbox.files.insert(path, Instant::now());
                }
            }
            inbox.rescan.extend(folders);
            drop(inbox);
            wake.notify_all();
        });
        let mode = if root.subfolders {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        watcher.and_then(|mut w| w.watch(&path, mode).map(|()| w))
    }
}
impl ChangeSource for DirectorySource {
    fn catch_up(
        &mut self,
        root: usize,
        folder: &WatchedFolder,
        deep: bool,
        state: &StateDb,
        out: &mut Vec<Change>,
    ) -> Result<CatchUp> {
        let started = Instant::now();
        let mut stats = CatchUp {
            deep,
            ..Default::default()
        };
        // A full pass interrupted before goes on where it was.
        let pass = deep.then(|| state.pass(folder)).flatten();
        let mut queue = vec![folder.path.clone()];
        let mut seen = HashSet::new();
        while let Some(dir) = queue.pop() {
            if !seen.insert(dir.clone()) {
                continue;
            }
            // Read before listing: anything added later changes it again.
            let Some(stamp) = folder_stamp(&dir) else {
                if dir == folder.path {
                    anyhow::bail!("{} is not available", dir.display());
                }
                stats.missed += usize::from(dir.exists());
                continue;
            };
            stats.folders += 1;
            let known = state.folder(folder, &dir)?;
            let subdirs = match known {
                Some((old, subdirs, done))
                    if old == stamp && (!deep || pass.is_some_and(|p| p == done)) =>
                {
                    subdirs
                }
                _ => {
                    let (_, subdirs) = match list(&dir) {
                        Ok(listing) => listing,
                        // Not ours to read (a system folder): left out. Any
                        // other reason may pass: asked again.
                        Err(e) if dir != folder.path => {
                            let refused = e.chain().any(|c| {
                                c.downcast_ref::<std::io::Error>().is_some_and(|e| {
                                    e.kind() == std::io::ErrorKind::PermissionDenied
                                })
                            });
                            stats.missed += usize::from(!refused && dir.exists());
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    let subdirs = if folder.subfolders { subdirs } else { vec![] };
                    stats.changed += 1;
                    out.push(Change::Folder {
                        root,
                        dir: dir.clone(),
                        stamp,
                        subdirs: subdirs.clone(),
                    });
                    subdirs
                }
            };
            if folder.subfolders {
                queue.extend(subdirs.into_iter().rev());
            }
        }
        state.retain_folders(folder, &seen)?;
        stats.ms = started.elapsed().as_millis() as u64;
        Ok(stats)
    }
    fn take_live(&mut self) -> Vec<Change> {
        let ended = std::mem::take(&mut self.inbox.0.lock().unwrap().ended);
        for root in ended {
            self.again[root].ended();
        }
        for root in 0..self.roots.len() {
            if !self.again[root].take_due() {
                continue;
            }
            if !self.roots[root].path.is_dir() {
                self.again[root].ended();
                continue;
            }
            self.rewatch(root);
            if self.watchers[root].is_some() {
                // What happened meanwhile.
                self.inbox.0.lock().unwrap().rescan.insert(root);
            }
        }
        let (lock, _) = &*self.inbox;
        let mut inbox = lock.lock().unwrap();
        let mut out: Vec<Change> = inbox
            .rescan
            .drain()
            .map(|root| Change::Rescan { root })
            .collect();
        for path in inbox.removed.drain() {
            if let Some(root) = root_of(&self.roots, &path) {
                out.push(Change::Removed { root, path });
            }
        }
        let settled: Vec<PathBuf> = inbox
            .files
            .iter()
            .filter(|(_, at)| at.elapsed() >= self.settle)
            .map(|(p, _)| p.clone())
            .collect();
        for path in settled {
            inbox.files.remove(&path);
            if let Some(root) = root_of(&self.roots, &path) {
                out.push(Change::File { root, path });
            }
        }
        out
    }
    fn unsettled(&mut self) -> Vec<(usize, PathBuf)> {
        let mut inbox = self.inbox.0.lock().unwrap();
        (inbox.files.drain())
            .filter_map(|(path, _)| Some((root_of(&self.roots, &path)?, path)))
            .collect()
    }
    fn wait(&self, timeout: Duration) {
        let (lock, wake) = &*self.inbox;
        let inbox = lock.lock().unwrap();
        let due = inbox
            .files
            .values()
            .map(|at| self.settle.saturating_sub(at.elapsed()))
            .min();
        if !inbox.rescan.is_empty() || !inbox.removed.is_empty() || due == Some(Duration::ZERO) {
            return;
        }
        let timeout = due.map_or(timeout, |d| d.min(timeout));
        let _ = wake.wait_timeout(inbox, timeout);
    }
    fn rewatch(&mut self, root: usize) {
        let Some(folder) = self.roots.get(root) else {
            return;
        };
        let start = format!("Live updates unavailable for {}: ", folder.path.display());
        self.warnings.retain(|w| !w.starts_with(&start));
        self.watchers[root] = None;
        match self.watch(root) {
            Ok(watcher) => {
                self.watchers[root] = Some(watcher);
                self.again[root].begun();
            }
            Err(e) => {
                self.warnings.push(format!("{start}{e}"));
                self.again[root].ended();
            }
        }
    }
    fn warnings(&self) -> Vec<String> {
        self.warnings.clone()
    }
}

/// Seconds since the Unix epoch (status and fact timestamps).
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_damaged_watcher_state_is_started_anew() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("watch-state.sqlite3");
        std::fs::write(&path, vec![0x5au8; 8192]).unwrap();
        let state = StateDb::open(&path).expect("started anew");
        state.set_fact("x", "1").unwrap();
        assert_eq!(state.fact("x").as_deref(), Some("1"));
    }

    fn folder(path: &Path, subfolders: bool) -> WatchedFolder {
        WatchedFolder {
            path: path.into(),
            subfolders,
            ..Default::default()
        }
    }
    fn complete(state: &StateDb, root: &WatchedFolder, changes: &[Change]) {
        for change in changes {
            if let Change::Folder {
                dir,
                stamp,
                subdirs,
                ..
            } = change
            {
                state.set_folder(root, dir, stamp, subdirs, 0).unwrap();
            }
        }
    }
    fn dirs(changes: &[Change]) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = changes
            .iter()
            .filter_map(|c| match c {
                Change::Folder { dir, .. } => Some(dir.clone()),
                _ => None,
            })
            .collect();
        out.sort();
        out
    }
    /// Folder times have coarse resolution on some file systems.
    fn tick() {
        std::thread::sleep(Duration::from_millis(30));
    }

    #[test]
    fn catch_up_lists_only_folders_whose_entries_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("1.jpg"), b"x").unwrap();
        let state = StateDb::open(&tmp.path().join("state.sqlite3")).unwrap();
        let mut source = DirectorySource::new(&[]);
        let watched = folder(&root, true);
        let mut out = vec![];
        let first = source
            .catch_up(0, &watched, false, &state, &mut out)
            .unwrap();
        assert_eq!((first.folders, first.changed), (3, 3));
        // Nothing stored yet (as if interrupted): the pass repeats.
        let mut again = vec![];
        source
            .catch_up(0, &watched, false, &state, &mut again)
            .unwrap();
        assert_eq!(dirs(&again), dirs(&out));
        complete(&state, &watched, &out);
        let mut quiet = vec![];
        let stats = source
            .catch_up(0, &watched, false, &state, &mut quiet)
            .unwrap();
        assert_eq!((stats.folders, stats.changed), (3, 0));
        // A new file changes only its own folder; deep lists everything.
        tick();
        std::fs::write(b.join("2.png"), b"x").unwrap();
        let mut one = vec![];
        source
            .catch_up(0, &watched, false, &state, &mut one)
            .unwrap();
        assert_eq!(dirs(&one), vec![b.clone()]);
        let mut deep = vec![];
        let stats = source
            .catch_up(0, &watched, true, &state, &mut deep)
            .unwrap();
        assert_eq!((stats.deep, stats.changed), (true, 3));
        // A new subfolder is found through its changed parent.
        complete(&state, &watched, &deep);
        tick();
        let c = a.join("c");
        std::fs::create_dir(&c).unwrap();
        let mut nested = vec![];
        source
            .catch_up(0, &watched, false, &state, &mut nested)
            .unwrap();
        assert_eq!(dirs(&nested), vec![a.clone(), c.clone()]);
        // Without subfolders only the root is looked at.
        let flat = folder(&root, false);
        let mut top = vec![];
        let stats = source.catch_up(1, &flat, false, &state, &mut top).unwrap();
        assert_eq!((stats.folders, dirs(&top)), (1, vec![root.clone()]));
    }

    #[test]
    fn an_interrupted_full_pass_goes_on_where_it_was() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        let (a, b) = (root.join("a"), root.join("b"));
        for dir in [&a, &b] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let state = StateDb::open(&tmp.path().join("state.sqlite3")).unwrap();
        let mut source = DirectorySource::new(&[]);
        let watched = folder(&root, true);
        state
            .set_fact(&root_fact("pass", &watched), "77|x")
            .unwrap();
        assert_eq!(state.pass(&watched), Some(77));
        let mut check = |state: &StateDb, deep| {
            let mut out = vec![];
            source.catch_up(0, &watched, deep, state, &mut out).unwrap();
            out
        };
        let all = check(&state, true);
        assert_eq!(dirs(&all).len(), 3);
        // The pass got through the root and `a` (another pass through `b`).
        for change in &all {
            if let Change::Folder {
                dir,
                stamp,
                subdirs,
                ..
            } = change
            {
                let pass = if *dir == b { 5 } else { 77 };
                state
                    .set_folder(&watched, dir, stamp, subdirs, pass)
                    .unwrap();
            }
        }
        assert_eq!(dirs(&check(&state, true)), vec![b.clone()]);
        // Changed since: gone through again.
        tick();
        std::fs::write(a.join("1.jpg"), b"x").unwrap();
        assert_eq!(dirs(&check(&state, true)), vec![a.clone(), b.clone()]);
        // Not told apart when only changes are asked for.
        assert_eq!(dirs(&check(&state, false)), vec![a]);
        state.restart_pass(&watched).unwrap();
        assert_eq!(dirs(&check(&state, true)).len(), 3);
    }
    /// Windows gathers changes in a list of its own while the program is busy
    /// with the ones before. When that runs over, it is told: everything is
    /// looked at again.
    #[test]
    fn changes_that_the_system_could_not_keep_are_told() {
        const FILES: usize = 3000;
        // (Wine does not tell.)
        if model::under_wine() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut busy = true;
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<_>| {
            if std::mem::take(&mut busy) {
                std::thread::sleep(Duration::from_millis(1500));
            }
            let _ = tx.send(event);
        })
        .unwrap();
        watcher
            .watch(dir.path(), RecursiveMode::NonRecursive)
            .unwrap();
        std::fs::write(dir.path().join("first.png"), "").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        for n in 0..FILES {
            std::fs::write(dir.path().join(format!("an image {n}.png")), "").unwrap();
        }
        let (mut told, mut again) = (HashSet::new(), false);
        while let Ok(event) = rx.recv_timeout(Duration::from_secs(3)) {
            match event {
                Ok(event) if !event.need_rescan() => told.extend(event.paths),
                _ => again = true,
            }
        }
        let told = told.len();
        assert!(
            again || told > FILES,
            "{told} of {FILES} told, no more said"
        );
    }
    #[test]
    fn live_files_settle_before_they_are_handed_over() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("in");
        std::fs::create_dir_all(&root).unwrap();
        let mut source =
            DirectorySource::with_settle(&[folder(&root, true)], Duration::from_millis(300));
        assert!(source.warnings.is_empty(), "{:?}", source.warnings);
        let path = root.join("new.jpg");
        std::fs::write(&path, b"partial").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut got = vec![];
        while got.is_empty() && Instant::now() < deadline {
            source.wait(Duration::from_millis(100));
            got = source.take_live();
        }
        assert!(
            got.contains(&Change::File {
                root: 0,
                path: path.clone()
            }),
            "{got:?}"
        );
        std::fs::remove_file(&path).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut removed = vec![];
        while !removed.contains(&Change::Removed {
            root: 0,
            path: path.clone(),
        }) && Instant::now() < deadline
        {
            source.wait(Duration::from_millis(100));
            removed.extend(source.take_live());
        }
        assert!(
            removed.contains(&Change::Removed { root: 0, path }),
            "{removed:?}"
        );
    }

    #[test]
    fn events_map_to_the_most_specific_watched_root() {
        let roots = [
            folder(Path::new("/p"), true),
            folder(Path::new("/p/inner"), false),
        ];
        assert_eq!(root_of(&roots, Path::new("/p/x/1.jpg")), Some(0));
        assert_eq!(root_of(&roots, Path::new("/p/inner/1.jpg")), Some(1));
        assert_eq!(root_of(&roots, Path::new("/p/inner/deep/1.jpg")), Some(0));
        assert_eq!(root_of(&roots, Path::new("/q/1.jpg")), None);
        assert_eq!(
            sidecar_image(Path::new("/p/1.jpg.xmp")),
            Some(PathBuf::from("/p/1.jpg"))
        );
    }
}
