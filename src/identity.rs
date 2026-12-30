//! Conservative local-file identity and persistent mark ownership, never content matching.
use crate::{
    model::{Library, PhotoMeta},
    ratings::Mark,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};

#[cfg(test)]
thread_local! {
    /// `capture` calls on this thread (tests).
    pub static CAPTURES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How long each takes at least on this thread, as on a slow drive (tests).
    pub static CAPTURE_TIME: std::cell::Cell<std::time::Duration> =
        const { std::cell::Cell::new(std::time::Duration::ZERO) };
}
pub fn capture(path: &Path) -> Option<String> {
    #[cfg(test)]
    {
        CAPTURES.with(|c| c.set(c.get() + 1));
        std::thread::sleep(CAPTURE_TIME.get());
    }
    // Do not assign ownership through file symlinks or multiply linked files.
    if fs::symlink_metadata(path).ok()?.file_type().is_symlink() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let created = match meta.created().ok()?.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos().to_string(),
        Err(e) => format!("-{}", e.duration().as_nanos()),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return None;
        }
        Some(format!("unix:{}:{}:{created}", meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
            BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO,
        };
        let mut links: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let mut info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        // Handles belong to this scope and close before any subsequent rename.
        unsafe {
            if GetFileInformationByHandle(file.as_raw_handle(), &mut links) == 0
                || links.nNumberOfLinks != 1
            {
                return None;
            }
            if GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&mut info as *mut FILE_ID_INFO).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            ) == 0
            {
                return None;
            }
        }
        if info.VolumeSerialNumber == 0 || info.FileId.Identifier == [0; 16] {
            return None;
        }
        Some(format!(
            "windows:{}:{:032x}:{created}",
            info.VolumeSerialNumber,
            u128::from_le_bytes(info.FileId.Identifier)
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = created;
        None
    }
}

#[cfg(windows)]
fn case_rename(a: &Path, b: &Path) -> bool {
    a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
        && fs::canonicalize(a)
            .ok()
            .zip(fs::canonicalize(b).ok())
            .is_some_and(|(a, b)| a == b)
}
#[cfg(not(windows))]
fn case_rename(_a: &Path, _b: &Path) -> bool {
    false
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkRecord {
    pub path: PathBuf,
    pub favorite: bool,
    pub elite: bool,
    /// Should the path hold another file than this one, the marks go to that
    /// file: the library came from a backup (the image may have been written
    /// again since), or a keyword save may have replaced the file just before
    /// NoirView stopped. Until the image is seen once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_path: bool,
}
impl MarkRecord {
    pub fn mark(&self) -> Option<crate::ratings::Mark> {
        crate::ratings::Mark::new(self.favorite, self.elite)
    }
}
/// Marks whose file was replaced by another one at the same path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aside {
    pub path: PathBuf,
    pub favorite: bool,
    pub elite: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TrackedMarks {
    records: BTreeMap<String, MarkRecord>,
    #[serde(skip)]
    changed: BTreeSet<String>,
}
impl TrackedMarks {
    pub fn get(&self, id: &str) -> Option<&MarkRecord> {
        self.records.get(id)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &MarkRecord)> {
        self.records.iter()
    }
    pub fn set(&mut self, id: String, value: Option<MarkRecord>) {
        self.changed.insert(id.clone());
        if let Some(value) = value {
            self.records.insert(id, value);
        } else {
            self.records.remove(&id);
        }
    }
    /// What is known of `id` here is saved again (the library has something
    /// else).
    pub fn save_again(&mut self, id: &str) {
        self.changed.insert(id.into());
    }
    /// As they are `saved`, but for those changed here since; not the ones
    /// `older` than what is saved.
    pub fn follow(&mut self, mut saved: Self, older: impl Fn(&MarkRecord) -> bool) {
        (self.changed).retain(|id| !self.records.get(id).is_some_and(&older));
        for id in &self.changed {
            match self.records.remove(id) {
                Some(record) => saved.records.insert(id.clone(), record),
                None => saved.records.remove(id),
            };
        }
        self.records = saved.records;
    }
    pub fn clear_changes(&mut self) {
        self.changed.clear();
    }
    pub fn take_changes(&mut self) -> BTreeMap<String, Option<MarkRecord>> {
        std::mem::take(&mut self.changed)
            .into_iter()
            .map(|id| {
                let value = self.records.get(&id).cloned();
                (id, value)
            })
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct Observation {
    pub identity: Option<String>,
}
#[derive(Debug, Default)]
pub struct Snapshot {
    pub paths: BTreeMap<PathBuf, Observation>,
    pub serial: u64,
}
impl Library {
    /// `path`'s marks stay with the path even if it holds another file when
    /// it is seen next (`MarkRecord::by_path`). Marks not tied to a file yet
    /// follow their path anyway.
    pub fn keep_marks_by_path(&mut self, path: &Path) {
        let Some(meta) = self.photos.get(path).filter(|m| m.favorite || m.elite) else {
            return;
        };
        let Some(id) = meta.identity.clone() else {
            return;
        };
        let record = MarkRecord {
            path: path.into(),
            favorite: meta.favorite,
            elite: meta.elite,
            by_path: true,
        };
        match self.tracked_marks.get(&id) {
            Some(known) if known.path != path || *known == record => {}
            _ => self.tracked_marks.set(id, Some(record)),
        }
    }
    /// Every mark of a library read from a backup (see `keep_marks_by_path`).
    pub fn keep_all_marks_by_path(&mut self) {
        let marked: Vec<PathBuf> = self
            .photos
            .iter()
            .filter(|(_, m)| m.favorite || m.elite)
            .map(|(p, _)| p.clone())
            .collect();
        for path in marked {
            self.keep_marks_by_path(&path);
        }
    }
    /// The marks of a library from a backup go where NoirView has moved their
    /// images since (`moves`: from, to; oldest first). An image no longer
    /// there, while there is one at its old place, was put back another way.
    pub fn follow_moves(&mut self, moves: impl IntoIterator<Item = (PathBuf, PathBuf)>) {
        // Where each marked image is now, and where the backup has it.
        let mut places: BTreeMap<PathBuf, PathBuf> = self
            .photos
            .iter()
            .filter(|(_, m)| m.favorite || m.elite)
            .map(|(p, _)| (p.clone(), p.clone()))
            .collect();
        for (from, to) in moves {
            if let Some(marked) = places.remove(&from) {
                places.insert(to, marked);
            }
        }
        // All leave first: one may have gone where another one was.
        let moved: Vec<_> = places
            .into_iter()
            .filter(|(to, marked)| to != marked && (to.is_file() || !marked.exists()))
            .filter_map(|(to, marked)| Some((to, self.photos.remove(&marked)?, marked)))
            .collect();
        for (to, mut meta, marked) in moved {
            // Moved by copying: another file, seen when its folder opens.
            if let Some(id) = meta.identity.take() {
                if self
                    .tracked_marks
                    .get(&id)
                    .is_some_and(|m| m.path == marked)
                {
                    self.tracked_marks.set(id, None);
                }
            }
            self.photos.insert(to, meta);
        }
    }
    /// A library from a backup keeps the marks made after it: those that the
    /// library in use (`now`) has. Marks taken off since come back.
    pub fn keep_newer_marks(&mut self, now: &Library) {
        let marked = |m: &PhotoMeta| m.favorite || m.elite;
        // Images that the backup has under another name (renamed since by
        // another program): the mark is where the image is now.
        let places: BTreeMap<String, PathBuf> = (self.photos.iter())
            .filter_map(|(path, meta)| Some((meta.identity.clone()?, path.clone())))
            .collect();
        for (path, meta) in now.photos.iter().filter(|(_, m)| marked(m)) {
            let place = meta.identity.as_ref().and_then(|id| places.get(id));
            if let Some(place) = place.filter(|place| *place != path) {
                self.photos.remove(place);
            }
        }
        for (path, meta) in now.photos.iter().filter(|(_, m)| marked(m)) {
            self.photos.remove(path);
            let mut meta = meta.clone();
            meta.tags = Default::default();
            self.photos.insert(path.clone(), meta);
        }
        self.sync_marks(None);
        // As they are tied to their files now, and those kept aside.
        for (id, record) in now.tracked_marks.iter() {
            let meta = self.photos.get(&record.path).filter(|m| marked(m));
            if meta.is_none_or(|m| m.identity.as_ref() == Some(id)) {
                self.tracked_marks.set(id.clone(), Some(record.clone()));
            }
        }
        self.photos.clear_changes();
        self.tracked_marks.clear_changes();
    }
    /// The marks kept for files that `paths` no longer hold: another file is
    /// there now, without marks of its own.
    pub fn marks_aside<'a>(&self, paths: impl Iterator<Item = &'a PathBuf>) -> Vec<Aside> {
        let mut kept: BTreeMap<&Path, (bool, bool)> = BTreeMap::new();
        for (id, record) in self.tracked_marks.iter() {
            let now = self.photos.get(&record.path);
            if now.is_none_or(|m| !m.favorite && !m.elite && m.identity.as_ref() != Some(id)) {
                let marks = kept.entry(&record.path).or_default();
                marks.0 |= record.favorite;
                marks.1 |= record.elite;
            }
        }
        if kept.is_empty() {
            return vec![];
        }
        paths
            .filter_map(|path| {
                kept.get(path.as_path()).map(|marks| Aside {
                    path: path.clone(),
                    favorite: marks.0,
                    elite: marks.1,
                })
            })
            .collect()
    }
    /// Gives marks kept aside to the files at their paths now.
    pub fn put_marks_back(&mut self, asides: &[Aside]) {
        let paths: BTreeMap<&Path, &Aside> = asides.iter().map(|a| (a.path.as_path(), a)).collect();
        let old: Vec<String> = self
            .tracked_marks
            .iter()
            .filter(|(_, m)| paths.contains_key(m.path.as_path()))
            .map(|(id, _)| id.clone())
            .collect();
        for id in old {
            self.tracked_marks.set(id, None);
        }
        for aside in asides {
            let meta = self.photos.entry(aside.path.clone()).or_default();
            meta.favorite |= aside.favorite;
            meta.elite |= aside.elite;
        }
    }
    /// Keywords were written in the file at `path`, which was `was` just
    /// before: whether another program had put its own image there since the
    /// marks were made (they are not that image's, and stay with their own).
    pub fn another_file(&self, path: &Path, was: Option<&String>) -> bool {
        let known = self.photos.get(path).and_then(|m| m.identity.as_ref());
        known.zip(was).is_some_and(|(known, was)| {
            known != was && !(self.tracked_marks.get(known)).is_some_and(|m| m.by_path)
        })
    }
    /// NoirView wrote the file at `path` again: the marks are the new file's,
    /// `now` as its writer saw it. (None: whatever is there when the library
    /// is saved.)
    pub fn rebind_file(&mut self, path: &Path, now: Option<String>) {
        if let Some(old) = self.photos.get(path).and_then(|m| m.identity.clone()) {
            if self.tracked_marks.get(&old).is_some_and(|m| m.path == path) {
                self.tracked_marks.set(old, None);
            }
        }
        if self
            .photos
            .get(path)
            .is_some_and(|m| m.favorite || m.elite || m.identity.is_some())
        {
            let meta = self.photos.file_of(path.into());
            // (Saved again before the library was: the first one is kept.)
            let before = meta.rebound_from.take().or(meta.identity.take());
            meta.rebound_from = Some(before.unwrap_or_default());
            meta.identity = now;
        }
    }
    pub fn sync_marks(&mut self, snapshot: Option<&Snapshot>) {
        for (path, id) in std::mem::take(&mut self.photos.removed_marks) {
            if self.tracked_marks.get(&id).is_some_and(|m| m.path == path) {
                self.tracked_marks.set(id, None);
            }
        }
        for path in std::mem::take(&mut self.photos.marks_dirty) {
            let Some(meta) = self.photos.get(&path) else {
                continue;
            };
            if meta.rebound_from.is_some() {
                continue;
            }
            if meta.identity.is_none() && (meta.favorite || meta.elite) {
                if let Some(id) = snapshot
                    .and_then(|s| s.paths.get(&path))
                    .and_then(|o| o.identity.clone())
                {
                    self.photos.file_of(path.clone()).identity = Some(id);
                    self.photos.marks_dirty.remove(&path);
                }
            }
            let meta = &self.photos[&path];
            let Some(id) = &meta.identity else {
                continue;
            };
            if self.tracked_marks.get(id).is_some_and(|m| m.path != path) {
                continue;
            }
            let record = (meta.favorite || meta.elite).then(|| MarkRecord {
                path: path.clone(),
                favorite: meta.favorite,
                elite: meta.elite,
                by_path: self.tracked_marks.get(id).is_some_and(|m| m.by_path),
            });
            // A record not known here is another path's: only the saved
            // library has it, and saving `path` lets go of its own.
            if record.is_none() && self.tracked_marks.get(id).is_none() {
                continue;
            }
            self.tracked_marks.set(id.clone(), record);
        }
    }
}

#[derive(Debug)]
pub struct Plan {
    pub guard: BTreeMap<PathBuf, Option<PhotoMeta>>,
    pub photos: BTreeMap<PathBuf, (Option<PhotoMeta>, Option<PhotoMeta>)>,
    pub marks: BTreeMap<String, (Option<MarkRecord>, Option<MarkRecord>)>,
    pub snapshot: Arc<Snapshot>,
    pub relocated: usize,
    /// Marked images whose path holds another file now: their marks are kept
    /// aside (`Library::marks_aside`).
    pub replaced: usize,
    /// Other old places of images found elsewhere: nothing is known of them.
    pub gone: Vec<PathBuf>,
}

// Called on the state worker after the latest UI delta has committed. Filesystem
// probes and the full library clone never run on the UI thread.
pub fn plan(original: &Library, snapshot: Arc<Snapshot>) -> Plan {
    let mut next = original.clone();
    next.photos.clear_changes();
    next.tracked_marks.clear_changes();
    let mut found: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for (path, o) in &snapshot.paths {
        if let Some(id) = &o.identity {
            found.entry(id.clone()).or_default().push(path.clone());
        }
    }
    let mut owners: BTreeMap<&str, Vec<&PathBuf>> = BTreeMap::new();
    for (path, meta) in original.photos.iter() {
        if let Some(id) = meta
            .identity
            .as_ref()
            .filter(|_| meta.favorite || meta.elite)
        {
            owners.entry(id).or_default().push(path);
        }
    }
    // Bind legacy path marks only while that exact path can actually be observed.
    for (path, meta) in original.photos.iter() {
        if meta.identity.is_some() || !(meta.favorite || meta.elite) {
            continue;
        }
        let Some(id) = snapshot.paths.get(path).and_then(|o| o.identity.as_ref()) else {
            continue;
        };
        if found[id].len() != 1
            || next.tracked_marks.get(id).is_some()
            || capture(path).as_ref() != Some(id)
        {
            continue;
        }
        next.photos.entry(path.clone()).or_default().identity = Some(id.clone());
        next.tracked_marks.set(
            id.clone(),
            Some(MarkRecord {
                path: path.clone(),
                favorite: meta.favorite,
                elite: meta.elite,
                by_path: false,
            }),
        );
    }
    // The image had its mark in it (or beside it) at `from`, and says at `to`
    // that it has none.
    let taken_off = |from: &Path, to: &Path| {
        original.settings.marks_in_images
            && original.ratings.get(from).is_some()
            && crate::metadata::read_all(to)
                .is_ok_and(|now| now.rating.is_some_and(|r| Mark::from_rating(r).is_none()))
    };
    // What is at `path` now, where the file `id` (found at `target`) was:
    // nothing or another file. None: not known, or the same file still.
    let now_at = |path: &Path, target: &Path, id: &String| match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        Ok(_) => match capture(path) {
            Some(same) if &same == id => case_rename(path, target).then_some(None),
            other => other.map(Some),
        },
        // Permission errors and unsupported identity are not proof of absence.
        Err(_) => None,
    };
    let mut gone = Vec::new();
    let mut relocated = 0;
    let mut replaced = 0;
    let mut guard = BTreeMap::new();
    let records = next
        .tracked_marks
        .iter()
        .map(|(id, m)| (id.clone(), m.clone()))
        .collect::<Vec<_>>();
    for (id, mut record) in records {
        let Some(paths) = found.get(&id).filter(|p| p.len() == 1) else {
            continue;
        };
        let target = &paths[0];
        let from = record.path.clone();
        guard.insert(from.clone(), original.photos.get(&from).cloned());
        guard.insert(target.clone(), original.photos.get(target).cloned());
        if capture(target).as_ref() != Some(&id) {
            continue;
        }
        // All its other places: its mark can have been read at a new one
        // before the file was known to be the same.
        let mut others: std::collections::BTreeSet<&PathBuf> =
            (owners.get(id.as_str()).into_iter().flatten().copied()).collect();
        others.insert(&from);
        others.remove(target);
        let Some(others) = (others.into_iter())
            .map(|path| Some((path, now_at(path, target, &id)?)))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let there = (next.photos.get(target)).filter(|m| m.favorite || m.elite);
        if target != &from && there.is_some_and(|m| m.identity.as_ref().is_some_and(|i| i != &id)) {
            continue;
        }
        // Marked at its new place too (its own rating was read there, or
        // it was marked by hand): that is the newer mark.
        let marked = there.map(|m| (m.favorite, m.elite));
        // The same place, marked since without the file's record (moved away
        // in one window and back in another).
        let since = marked.filter(|_| there.is_some_and(|m| m.identity.is_none()));
        // The file itself is found: from now on the marks are the file's.
        let by_path = std::mem::take(&mut record.by_path);
        for (path, now) in others {
            // Retire the old projection, retaining durable identity ownership.
            if (next.photos.get(path)).is_some_and(|m| m.identity.as_ref() == Some(&id)) {
                if now.is_some() {
                    let meta = next.photos.entry(path.clone()).or_default();
                    meta.favorite = false;
                    meta.elite = false;
                    meta.identity = now;
                } else {
                    next.photos.remove(path);
                }
            }
            if path != &from {
                gone.push(path.clone());
            }
        }
        if target != &from {
            // The mark it had in it has been taken off since.
            if marked.is_none() && taken_off(&from, target) {
                gone.push(from);
                next.tracked_marks.set(id, None);
                continue;
            }
            match marked {
                Some((favorite, elite)) => (record.favorite, record.elite) = (favorite, elite),
                None => relocated += 1,
            }
            record.path = target.clone();
            next.tracked_marks.set(id.clone(), Some(record.clone()));
        } else if let Some((favorite, elite)) = since {
            (record.favorite, record.elite) = (favorite, elite);
            next.tracked_marks.set(id.clone(), Some(record.clone()));
        } else if by_path {
            next.tracked_marks.set(id.clone(), Some(record.clone()));
        }
        let meta = next.photos.entry(target.clone()).or_default();
        meta.identity = Some(id);
        meta.favorite = record.favorite;
        meta.elite = record.elite;
    }
    // Saved again (by another program, or in another window): the same image,
    // no other file in its place, when the same mark is in it, or another in
    // the place of the one it had. (Which one is read from it as always.)
    let says = |path: &Path, record: &MarkRecord| {
        let mark = if record.elite {
            Mark::Elite
        } else {
            Mark::Favorite
        };
        original.settings.marks_in_images
            && (record.elite || record.favorite)
            && crate::metadata::read_all(path).is_ok_and(|now| {
                now.rating.and_then(Mark::from_rating) == Some(mark)
                    || now.rating.is_some() && original.ratings.get(path).is_some()
            })
    };
    // A reused path must not display the previous object's marks. Its identity
    // record stays archived even when the original object is outside this scan.
    for (path, o) in &snapshot.paths {
        let Some(meta) = next.photos.get(path) else {
            continue;
        };
        if meta.identity.is_some() && meta.identity != o.identity && capture(path) == o.identity {
            let old = meta.identity.clone().unwrap();
            let by_path = next
                .tracked_marks
                .get(&old)
                .filter(|m| m.path == *path && !found.contains_key(&old))
                .filter(|m| m.by_path || says(path, m))
                .cloned();
            if let Some(mut record) = by_path {
                // Not readable now: decided when the file is seen.
                let Some(id) = o.identity.clone() else {
                    continue;
                };
                if next.tracked_marks.get(&id).is_none() && found[&id].len() == 1 {
                    record.by_path = false;
                    let meta = next.photos.entry(path.clone()).or_default();
                    meta.favorite = record.favorite;
                    meta.elite = record.elite;
                    meta.identity = Some(id.clone());
                    next.tracked_marks.set(old, None);
                    next.tracked_marks.set(id, Some(record));
                    continue;
                }
            }
            // Force an ownership delta even when the archived record is unchanged:
            // retiring a reused/unsupported path must not delete its old owner.
            if let Some(record) = next.tracked_marks.get(&old).cloned() {
                next.tracked_marks.set(old, Some(record));
            }
            let own = o
                .identity
                .as_ref()
                .and_then(|id| next.tracked_marks.get(id))
                .filter(|m| m.path == *path)
                .cloned();
            let meta = next.photos.entry(path.clone()).or_default();
            if o.identity.is_some() && own.is_none() && (meta.favorite || meta.elite) {
                replaced += 1;
            }
            meta.favorite = own.as_ref().is_some_and(|m| m.favorite);
            meta.elite = own.as_ref().is_some_and(|m| m.elite);
            meta.identity = o.identity.clone();
        }
    }
    let photos: BTreeMap<PathBuf, (Option<PhotoMeta>, Option<PhotoMeta>)> = next
        .photos
        .take_changes()
        .into_iter()
        .filter_map(|(p, m)| {
            let old = original.photos.get(&p).cloned();
            (old != m).then_some((p, (old, m)))
        })
        .collect();
    let marks = next
        .tracked_marks
        .take_changes()
        .into_iter()
        .map(|(id, m)| {
            let old = original.tracked_marks.get(&id).cloned();
            (id, (old, m))
        })
        .collect();
    for (path, (expected, _)) in &photos {
        guard.insert(path.clone(), expected.clone());
    }
    Plan {
        guard,
        photos,
        marks,
        snapshot,
        relocated,
        replaced,
        gone,
    }
}

impl Plan {
    /// The marked images found elsewhere: from, to.
    pub fn moves(&self) -> Vec<(PathBuf, PathBuf)> {
        (self.marks.values())
            .filter_map(|(old, new)| Some((old.as_ref()?, new.as_ref()?)))
            .filter(|(old, new)| old.path != new.path && (new.favorite || new.elite))
            .map(|(old, new)| (old.path.clone(), new.path.clone()))
            .collect()
    }
    /// Err: something changed here after the plan was asked for, or the
    /// library had something else to begin with. What differs is saved again,
    /// so that the next plan is made of what is known here.
    pub fn apply(self, lib: &mut Library) -> Result<usize, ()> {
        let mut differs = false;
        for (path, expected) in &self.guard {
            let actual = lib.photos.get(path);
            let matches = match (actual, expected.as_ref()) {
                (None, None) => true,
                // Keywords read for the open list (or an unmarked row left
                // by an earlier version), no marks: as if absent.
                (Some(a), None) => !a.is_durable(),
                (None, Some(e)) => !e.is_durable(),
                // Keywords are not in the library (the plan is made from
                // it): only the marks and the identity are compared.
                (Some(a), Some(e)) => {
                    a.rebound_from.is_none()
                        && a.favorite == e.favorite
                        && a.elite == e.elite
                        && (a.identity.is_none() || a.identity == e.identity)
                }
            };
            if !matches {
                lib.photos.save_again(path);
                differs = true;
            }
        }
        for (id, (expected, _)) in &self.marks {
            if lib.tracked_marks.get(id).is_some() && lib.tracked_marks.get(id) != expected.as_ref()
            {
                lib.tracked_marks.save_again(id);
                differs = true;
            }
        }
        if differs {
            return Err(());
        }
        for (path, (_, value)) in self.photos {
            if let Some(mut meta) = value {
                // The keywords read for the open list stay with the path.
                meta.tags = lib
                    .photos
                    .get(&path)
                    .map(|m| m.tags.clone())
                    .unwrap_or_default();
                lib.photos.insert(path, meta);
            } else {
                // The file has gone from the path (its keywords with it).
                lib.photos.remove(&path);
            }
        }
        for (id, (_, value)) in self.marks {
            lib.tracked_marks.set(id, value);
        }
        Ok(self.relocated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(path: &Path) {
        fs::write(path, b"independent file").unwrap();
    }
    fn snapshot(paths: &[&Path]) -> Arc<Snapshot> {
        Arc::new(Snapshot {
            paths: paths
                .iter()
                .map(|p| {
                    (
                        p.to_path_buf(),
                        Observation {
                            identity: capture(p),
                        },
                    )
                })
                .collect(),
            serial: 0,
        })
    }
    fn marked(path: &Path) -> Library {
        let id =
            capture(path).expect("Test filesystem must expose stable identity + creation time");
        let mut lib = Library::default();
        lib.photos.insert(
            path.into(),
            PhotoMeta {
                favorite: true,
                elite: true,
                identity: Some(id),
                ..Default::default()
            },
        );
        lib.sync_marks(None);
        lib.photos.clear_changes();
        lib.tracked_marks.clear_changes();
        lib
    }
    #[test]
    fn identity_survives_rename_but_not_copy_or_replacement_and_releases_handles() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.jpg");
        let b = dir.path().join("b.jpg");
        let c = dir.path().join("c.jpg");
        file(&a);
        let id = capture(&a).unwrap();
        fs::rename(&a, &b).unwrap();
        assert_eq!(capture(&b), Some(id.clone()));
        fs::copy(&b, &c).unwrap();
        assert_ne!(capture(&c), Some(id));
        fs::remove_file(&b).unwrap();
        assert!(capture(&b).is_none());
    }
    #[test]
    fn case_only_rename_updates_the_canonical_mark_path() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("MixedÉ.JPG");
        let b = dir.path().join("mixedé.jpg");
        file(&a);
        let mut lib = marked(&a);
        fs::rename(&a, &b).unwrap();
        let p = plan(&lib, snapshot(&[&b]));
        assert_eq!(p.relocated, 1);
        p.apply(&mut lib).unwrap();
        lib.sync_marks(None);
        assert!(lib.photos[&b].elite);
        assert!(!lib.photos.contains_key(&a));
    }
    #[test]
    fn rename_move_projection_and_archive_reuse_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.jpg");
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        let b = other.join("renamed.jpg");
        file(&a);
        let mut lib = marked(&a);
        let id = capture(&a).unwrap();
        fs::rename(&a, &b).unwrap();
        let p = plan(&lib, snapshot(&[&b]));
        assert_eq!(p.relocated, 1);
        p.apply(&mut lib).unwrap();
        lib.sync_marks(None);
        assert!(!lib.photos.contains_key(&a));
        assert!(lib.photos[&b].elite);
        assert_eq!(lib.tracked_marks.get(&id).unwrap().path, b);
        assert_eq!(plan(&lib, snapshot(&[&b])).relocated, 0);
    }
    /// What a renamed image's own rating says at its new name is newer than
    /// the record of its old name, which must not come back later.
    #[test]
    fn a_renamed_images_mark_is_what_was_last_made_of_it() {
        use crate::ratings::Mark;
        let dir = tempfile::tempdir().unwrap();
        // (The mark is beside the image: the file itself stays the same.)
        let (a, b) = (dir.path().join("a.bmp"), dir.path().join("b.bmp"));
        let beside = crate::metadata::sidecar;
        let planned = |lib: &mut Library| {
            lib.sync_marks(Some(&snapshot(&[&b])));
            let p = plan(lib, snapshot(&[&b]));
            let (moves, left) = (p.moves(), p.gone.clone());
            p.apply(lib).unwrap();
            lib.ratings_follow(&moves, &left);
            lib.sync_marks(Some(&snapshot(&[&b])));
        };
        let renamed = || {
            let _ = fs::remove_file(&b);
            image::RgbImage::new(4, 4).save(&a).unwrap();
            crate::metadata::write_mark(&a, Some(Mark::Elite)).unwrap();
            let mut lib = marked(&a);
            lib.ratings.set(&a, Some(Mark::Elite));
            fs::rename(&a, &b).unwrap();
            fs::rename(beside(&a), beside(&b)).unwrap();
            lib
        };
        // Read at its new name before its identity is looked at.
        for bound in [false, true] {
            let mut lib = renamed();
            assert!(lib.rating_read(&b, Some(5)));
            if bound {
                lib.sync_marks(Some(&snapshot(&[&b])));
            }
            planned(&mut lib);
            assert!(!lib.photos.contains_key(&a), "nothing left of the old name");
            assert_eq!(lib.tracked_marks.iter().next().unwrap().1.path, b);
            assert_eq!(lib.mark(&b), Some(Mark::Elite));
            assert_eq!(
                (lib.ratings.get(&a), lib.ratings.get(&b)),
                (None, Some(Mark::Elite))
            );
            assert!(lib.marks_not_in_images().is_empty());
            // Taken off now: it stays off.
            lib.set_mark(&b, None);
            crate::metadata::write_mark(&b, None).unwrap();
            lib.ratings.set(&b, None);
            planned(&mut lib);
            assert_eq!(lib.mark(&b), None);
        }
        // Its record is at the new name already (the mark had just been saved
        // to the image), and a name before that was left too.
        let mut lib = renamed();
        let id = capture(&b).unwrap();
        lib.tracked_marks.set(id.clone(), None);
        lib.photos.clear_changes();
        let before = dir.path().join("before.bmp");
        let meta = lib.photos.get(&a).unwrap().clone();
        lib.photos.insert(before.clone(), meta);
        lib.photos.clear_changes();
        lib.ratings.set(&before, Some(Mark::Elite));
        assert!(lib.rating_read(&b, Some(5)));
        lib.sync_marks(Some(&snapshot(&[&b])));
        assert_eq!(lib.tracked_marks.get(&id).unwrap().path, b);
        planned(&mut lib);
        let paths: Vec<_> = lib.photos.keys().cloned().collect();
        assert_eq!(paths, std::slice::from_ref(&b));
        assert_eq!(lib.mark(&b), Some(Mark::Elite));
        assert_eq!(
            (lib.ratings.get(&a), lib.ratings.get(&before)),
            (None, None)
        );
        assert_eq!(lib.ratings.get(&b), Some(Mark::Elite));
        // Another mark given at the new name.
        let mut lib = renamed();
        lib.set_mark(&b, Some(Mark::Favorite));
        planned(&mut lib);
        assert_eq!(lib.mark(&b), Some(Mark::Favorite));
        // Taken off before its identity was looked at.
        let mut lib = renamed();
        assert!(lib.rating_read(&b, Some(5)));
        lib.set_mark(&b, None);
        crate::metadata::write_mark(&b, None).unwrap();
        lib.ratings.set(&b, None);
        planned(&mut lib);
        assert_eq!(lib.mark(&b), None);
        assert!(lib.tracked_marks.iter().next().is_none());
        assert_eq!((lib.ratings.get(&a), lib.ratings.get(&b)), (None, None));
        // Its mark was never in the file (which has a rating of its own, as
        // from a camera): kept.
        let mut lib = renamed();
        crate::metadata::write_mark(&b, None).unwrap();
        lib.ratings.set(&a, None);
        planned(&mut lib);
        assert_eq!(lib.mark(&b), Some(Mark::Elite));
    }
    #[test]
    fn copy_and_same_name_different_object_never_receive_original_marks() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.jpg");
        let b = dir.path().join("copy.jpg");
        let hidden = dir.path().join("hidden.jpg");
        file(&a);
        let mut lib = marked(&a);
        let id = capture(&a).unwrap();
        fs::copy(&a, &b).unwrap();
        plan(&lib, snapshot(&[&a, &b])).apply(&mut lib).unwrap();
        assert!(!lib.photos.get(&b).is_some_and(|m| m.favorite));
        fs::rename(&a, &hidden).unwrap();
        fs::copy(&b, &a).unwrap();
        plan(&lib, snapshot(&[&a, &b])).apply(&mut lib).unwrap();
        lib.sync_marks(None);
        assert!(!lib.photos[&a].favorite);
        assert!(lib.tracked_marks.get(&id).unwrap().elite);
        plan(&lib, snapshot(&[&hidden])).apply(&mut lib).unwrap();
        lib.sync_marks(None);
        assert!(lib.photos[&hidden].elite);
        assert!(!lib.photos[&a].favorite);
    }
    #[test]
    fn reused_path_and_original_found_together_keep_distinct_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.jpg");
        let b = dir.path().join("b.jpg");
        file(&a);
        let mut lib = marked(&a);
        fs::rename(&a, &b).unwrap();
        file(&a);
        plan(&lib, snapshot(&[&a, &b])).apply(&mut lib).unwrap();
        lib.sync_marks(None);
        assert!(!lib.photos[&a].favorite);
        assert!(lib.photos[&b].favorite);
        assert!(lib.photos[&b].elite);
    }
    #[test]
    fn marks_kept_by_path_go_to_the_file_there_unless_the_original_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, new) = (
            dir.path().join("a.jpg"),
            dir.path().join("b.jpg"),
            dir.path().join("new"),
        );
        let replace = || {
            file(&new);
            fs::rename(&new, &a).unwrap();
        };
        let planned = |lib: &mut Library, paths: &[&Path]| {
            let p = plan(lib, snapshot(paths));
            let replaced = p.replaced;
            p.apply(lib).unwrap();
            lib.sync_marks(None);
            replaced
        };
        // Written again since the backup: the marks stay with the path...
        file(&a);
        let mut lib = marked(&a);
        let old = capture(&a).unwrap();
        lib.keep_all_marks_by_path();
        assert!(lib.tracked_marks.get(&old).unwrap().by_path);
        replace();
        // ...also when the file cannot be read at first (locked, two links).
        fs::hard_link(&a, &b).unwrap();
        assert_eq!(planned(&mut lib, &[&a]), 0);
        assert!(lib.photos[&a].elite);
        fs::remove_file(&b).unwrap();
        assert_eq!(planned(&mut lib, &[&a]), 0);
        assert!(lib.photos[&a].favorite && lib.photos[&a].elite);
        assert_eq!(lib.photos[&a].identity, capture(&a));
        assert!(lib.tracked_marks.get(&old).is_none());
        // Once: the next file at the path is another image, as before. Its
        // predecessor's marks are kept aside.
        replace();
        assert_eq!(planned(&mut lib, &[&a]), 1);
        assert!(!lib.photos[&a].favorite);
        assert_eq!(lib.marks_aside([a.clone()].iter()).len(), 1);
        // Seen unchanged: the same rule from then on.
        let mut lib = marked(&a);
        lib.keep_all_marks_by_path();
        planned(&mut lib, &[&a]);
        assert!(!lib.tracked_marks.iter().next().unwrap().1.by_path);
        // The original found elsewhere: the marks are its, not the new file's.
        let mut lib = marked(&a);
        lib.keep_all_marks_by_path();
        fs::rename(&a, &b).unwrap();
        file(&a);
        planned(&mut lib, &[&a, &b]);
        assert!(lib.photos[&b].elite && !lib.photos[&a].elite);
        assert!(!lib.tracked_marks.iter().next().unwrap().1.by_path);
        // A mark edited meanwhile keeps the rule.
        let mut lib = marked(&b);
        lib.keep_all_marks_by_path();
        lib.photos.entry(b.clone()).or_default().elite = false;
        lib.sync_marks(None);
        let record = lib.tracked_marks.iter().next().unwrap().1;
        assert!(record.by_path && !record.elite);
    }
    #[test]
    fn hardlinks_and_conflicting_legacy_marks_remain_unresolved() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.jpg");
        let b = dir.path().join("b.jpg");
        file(&a);
        let mut lib = marked(&a);
        let id = capture(&a).unwrap();
        fs::hard_link(&a, &b).unwrap();
        assert!(capture(&a).is_none());
        assert!(capture(&b).is_none());
        plan(&lib, snapshot(&[&a, &b])).apply(&mut lib).unwrap();
        lib.sync_marks(None);
        assert!(!lib.photos.get(&b).is_some_and(|m| m.elite));
        assert!(lib.tracked_marks.get(&id).is_some());
        fs::remove_file(&b).unwrap();
        let mut duplicate = snapshot(&[&a]);
        Arc::get_mut(&mut duplicate)
            .unwrap()
            .paths
            .insert(b.clone(), Observation { identity: Some(id) });
        assert_eq!(plan(&lib, duplicate).relocated, 0);
    }
    #[test]
    fn stale_plan_does_not_overwrite_new_mark_edits_but_keywords_do_not_stop_it() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.jpg");
        let b = dir.path().join("b.jpg");
        file(&a);
        let mut lib = marked(&a);
        fs::rename(&a, &b).unwrap();
        let p = plan(&lib, snapshot(&[&b]));
        lib.photos.entry(a.clone()).or_default().favorite = false;
        assert!(p.apply(&mut lib).is_err());
        assert!(!lib.photos.contains_key(&b));
        // Keywords are not in the library: read since the plan, they do not
        // stop it, and the marks move to the renamed file.
        lib.photos.entry(a.clone()).or_default().favorite = true;
        let p = plan(&lib, snapshot(&[&b]));
        lib.photos
            .set_keywords(a.clone(), ["new edit".to_string()].into_iter().collect());
        assert!(p.apply(&mut lib).is_ok());
        assert!(lib.photos[&b].favorite && lib.photos[&b].elite);
        assert!(!lib.photos.contains_key(&a));
    }
    #[test]
    fn archives_survive_json_backup_and_small_header_excludes_identity_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.jpg");
        file(&a);
        let lib = marked(&a);
        let bytes = serde_json::to_vec(&lib).unwrap();
        let restored: Library = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored.tracked_marks.iter().count(), 1);
        let header = lib.header();
        assert_eq!(header.tracked_marks.iter().count(), 0);
        assert!(header.photos.is_empty());
        let legacy: Library = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.tracked_marks.iter().count(), 0);
    }
}
