use anyhow::{bail, ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
/// Shared with a move under way: pause and stop (between two images), and
/// how far it is.
#[derive(Default)]
pub struct MoveControl {
    /// Told as the move begins: the names are free, or what to do is known.
    pub begun: Option<Box<dyn Fn() + Send + Sync>>,
    /// Told of each image once it is at its destination and before it leaves
    /// its folder (both files are there and the same).
    #[allow(clippy::type_complexity)]
    pub copied: Option<Box<dyn Fn(&Path, &Path) + Send + Sync>>,
    pub paused: AtomicBool,
    pub stop: AtomicBool,
    /// Images moved or skipped so far, of `total` (going on over several
    /// batches with the same control).
    pub done: AtomicUsize,
    pub total: AtomicUsize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MoveItem {
    pub source: PathBuf,
    pub target: PathBuf,
    pub done: bool,
}
#[derive(Clone, Copy, Debug)]
pub enum Conflict {
    Cancel,
    Skip,
    Rename,
}
#[derive(Default, Debug)]
pub struct MoveReport {
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub skipped: usize,
    /// Images gone from their folder before their turn.
    pub missing: usize,
    pub error: Option<String>,
    pub conflict: Vec<MoveItem>,
    /// Images left where they were by Stop.
    pub stopped: usize,
    /// Moved back (Undo in the move history).
    pub undo: bool,
}
/// A move under way, kept at the destination: what is to be moved where, and
/// after it a `Step` a line for what has become of the images (version 1 was
/// written anew for every image, which made large moves slow).
#[derive(Serialize, Deserialize)]
struct Journal {
    version: u32,
    items: Vec<MoveItem>,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Step {
    /// Which of the items.
    at: usize,
    /// Goes under this name instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<PathBuf>,
    /// Moved, or left where it is (Skip).
    done: bool,
    /// Was not in its folder any more.
    gone: bool,
}
struct JournalFile {
    path: PathBuf,
    file: fs::File,
}
impl JournalFile {
    fn create(path: PathBuf, items: &[MoveItem]) -> Result<Self> {
        // A name that is not text cannot be written down: such an image keeps
        // its place in the list only, and must not hold back the others.
        let written = |item: &MoveItem| {
            if crate::model::savable(&item.source) && crate::model::savable(&item.target) {
                item.clone()
            } else {
                MoveItem {
                    source: PathBuf::new(),
                    target: PathBuf::new(),
                    done: true,
                }
            }
        };
        let mut bytes = serde_json::to_vec(&Journal {
            version: 2,
            items: items.iter().map(written).collect(),
        })?;
        bytes.push(b'\n');
        crate::storage::atomic_write(&path, &bytes)?;
        let file = fs::OpenOptions::new().append(true).open(&path)?;
        Ok(Self { path, file })
    }
    /// `needed`: on the disk before the move goes on. (That an image has been
    /// moved is seen from the files too.)
    fn add(&mut self, mut step: Step, needed: bool) -> Result<()> {
        use std::io::Write;
        step.target = step.target.filter(|t| crate::model::savable(t));
        let mut line = serde_json::to_vec(&step)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        if needed {
            self.file.sync_data()?;
        }
        Ok(())
    }
    fn remove(self) -> Result<()> {
        drop(self.file);
        Ok(fs::remove_file(self.path)?)
    }
    /// The items as the last step left them.
    fn read(path: &Path) -> Result<Vec<MoveItem>> {
        let bytes = fs::read(path)?;
        // The end of a file being written when the power went may be zeros.
        let end = bytes.iter().rposition(|b| *b != 0).map_or(0, |n| n + 1);
        let mut values =
            serde_json::Deserializer::from_slice(&bytes[..end]).into_iter::<serde_json::Value>();
        let first = values.next().context("The move journal is empty")??;
        let mut journal: Journal = serde_json::from_value(first)?;
        ensure!(
            matches!(journal.version, 1 | 2),
            "Unknown move journal version"
        );
        let mut gone = std::collections::BTreeSet::new();
        for step in values {
            let step: Step = match step {
                Ok(step) => serde_json::from_value(step)?,
                // The last one, not written to its end.
                Err(e) if e.is_eof() => break,
                Err(e) => return Err(e.into()),
            };
            let item = (journal.items.get_mut(step.at)).context("Unknown image in a journal")?;
            if let Some(target) = step.target {
                item.target = target;
            }
            item.done |= step.done;
            if step.gone {
                gone.insert(step.at);
            }
        }
        let mut at = 0..;
        journal
            .items
            .retain(|_| !gone.contains(&at.next().unwrap()));
        Ok(journal.items)
    }
}
#[cfg(test)]
pub fn plan(files: &[PathBuf], dest: &Path) -> Result<Vec<MoveItem>> {
    plan_with(files, dest, false, 8)
}
/// A sequence name's number: a stem of digits only, at least `digits` long.
fn sequence_number(path: &Path, digits: usize) -> Option<u64> {
    let stem = path.file_stem()?.to_str()?;
    (stem.len() >= digits.max(1) && stem.bytes().all(|b| b.is_ascii_digit()))
        .then(|| stem.parse().ok())
        .flatten()
}
/// Targets for moving `files` into `dest`: sequence names of at least
/// `digits` digits continuing after the highest one already there (001.jpg,
/// 002.jpg, …; past 999, 1000), or the original file names (`keep_names`; a
/// name used twice in the batch gets " (2)", " (3)", …).
#[cfg(test)]
pub fn plan_with(
    files: &[PathBuf],
    dest: &Path,
    keep_names: bool,
    digits: usize,
) -> Result<Vec<MoveItem>> {
    plan_names(files, dest, keep_names, digits, false)
}
/// `plan_with`; `fill_gaps`: sequence names take the free numbers first
/// (1.png and 3.png there: 2.png, then 4.png), not only those after the
/// highest.
pub fn plan_names(
    files: &[PathBuf],
    dest: &Path,
    keep_names: bool,
    digits: usize,
    fill_gaps: bool,
) -> Result<Vec<MoveItem>> {
    let digits = digits.clamp(1, 8);
    ensure!(
        !dest.as_os_str().is_empty(),
        "Choose a destination folder (Browse…)"
    );
    ensure!(dest.is_dir(), "The destination must be an existing folder");
    let dest = dest.canonicalize()?;
    let mut max = 0u64;
    let mut taken = std::collections::HashSet::new();
    for e in fs::read_dir(&dest)? {
        let e = e?;
        if !e.file_type()?.is_file() {
            continue;
        }
        if let Some(n) = sequence_number(&e.path(), digits) {
            max = max.max(n);
            taken.insert(n);
        }
    }
    // The numbers to use, in order: with `fill_gaps` the free ones first, then those
    // after the highest.
    let mut next = 0u64;
    let mut number = || -> Result<u64> {
        loop {
            next = next.checked_add(1).context("Sequence overflow")?;
            if !fill_gaps && next <= max {
                next = max;
                continue;
            }
            if taken.insert(next) {
                return Ok(next);
            }
        }
    };
    let mut items = vec![];
    let mut used = std::collections::HashSet::new();
    for source in files {
        ensure!(
            source
                .parent()
                .context("Missing source parent")?
                .canonicalize()?
                != dest,
            "Source and destination folders must differ"
        );
        let ext = source
            .extension()
            .context("Missing image extension")?
            .to_string_lossy();
        let target = if keep_names {
            let name = source.file_name().context("Missing file name")?;
            let mut target = dest.join(name);
            // (Windows and macOS take `Ä.jpg` and `ä.jpg` for one name.)
            let taken = |target: &Path| {
                let name = target.file_name().unwrap_or_default();
                name.to_string_lossy().to_lowercase()
            };
            while !used.insert(taken(&target)) {
                target = suffixed(&target, 2)?;
            }
            target
        } else {
            let n = number()?;
            dest.join(format!("{n:0digits$}.{ext}"))
        };
        items.push(MoveItem {
            source: source.clone(),
            target,
            done: false,
        });
    }
    Ok(items)
}
pub fn hash(path: &Path) -> Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 128 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_vec())
}
/// An image being copied, before it has its name (`.tmp…`: not the folder's
/// watcher's business).
const COPYING: &str = ".tmp-noirview-move-";
/// What tells that a file was written again.
fn stamp(file: &fs::Metadata) -> Option<(u64, std::time::SystemTime)> {
    Some((file.len(), file.modified().ok()?))
}
/// Also a write-protected file: memory cards and network drives refuse it as
/// it is.
fn remove(path: &Path) -> std::io::Result<()> {
    let removed = fs::remove_file(path);
    #[cfg(windows)]
    if let Err(e) = &removed {
        let kept = fs::metadata(path).map(|now| now.permissions());
        if let Some(kept) = kept.ok().filter(|p| p.readonly()) {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                let mut open = kept.clone();
                #[allow(clippy::permissions_set_readonly_false)]
                open.set_readonly(false);
                fs::set_permissions(path, open)?;
                return fs::remove_file(path).inspect_err(|_| {
                    let _ = fs::set_permissions(path, kept);
                });
            }
        }
    }
    removed
}
fn safe_copy(source: &Path, target: &Path, verify: bool) -> Result<()> {
    let before = fs::metadata(source)?;
    ensure!(before.is_file(), "Source is not a file");
    let parent = target.parent().context("Target has no parent")?;
    let mut input = fs::File::open(source)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(COPYING)
        .tempfile_in(crate::model::long_path(parent))?;
    let bytes = std::io::copy(&mut input, &mut tmp)?;
    ensure!(bytes == before.len(), "Source size changed during copy");
    crate::metadata::keep_dates(tmp.as_file(), &before);
    #[cfg(unix)]
    let _ = tmp.as_file().set_permissions(before.permissions());
    tmp.as_file().sync_all()?;
    let after = fs::metadata(source)?;
    ensure!(
        before.len() == after.len() && before.modified()? == after.modified()?,
        "Source changed during copy"
    );
    if verify {
        ensure!(
            hash(source)? == hash(tmp.path())?,
            "Checksum mismatch; source was preserved"
        );
    }
    // persist_noclobber protects against another process creating the same name.
    tmp.persist_noclobber(crate::model::long_path(target))
        .map_err(|e| e.error)?;
    #[cfg(windows)]
    crate::metadata::keep_attributes(target, &before);
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
/// "name (k).ext" for the first k ≥ `from` (counting on from an existing
/// " (k)") that is not taken by a file or its sidecar.
fn suffixed(target: &Path, from: u64) -> Result<PathBuf> {
    let parent = target.parent().context("Missing parent")?;
    let ext = target.extension().map(|e| e.to_string_lossy().into_owned());
    let stem = target.file_stem().unwrap_or_default().to_string_lossy();
    let (base, mut k) = match stem.rsplit_once(" (") {
        Some((base, n)) if n.ends_with(')') => match n[..n.len() - 1].parse::<u64>() {
            Ok(n) => (base.to_owned(), (n + 1).max(from)),
            Err(_) => (stem.to_string(), from),
        },
        _ => (stem.to_string(), from),
    };
    loop {
        let name = match &ext {
            Some(ext) => format!("{base} ({k}).{ext}"),
            None => format!("{base} ({k})"),
        };
        let path = parent.join(name);
        if !path.exists() && !crate::metadata::sidecar(&path).exists() {
            return Ok(path);
        }
        k += 1;
        ensure!(k < 100_000, "No free name for {}", target.display());
    }
}
fn next_name(target: &Path) -> Result<PathBuf> {
    let parent = target.parent().context("Missing parent")?;
    // An original name (not a sequence number) gets " (2)" and so on; a
    // sequence name the next free number of the same width.
    let Some(mut n) = sequence_number(target, 1) else {
        return suffixed(target, 2);
    };
    let digits = target.file_stem().map_or(1, |s| s.len());
    let ext = target.extension().unwrap_or_default().to_string_lossy();
    for entry in fs::read_dir(parent)? {
        if let Some(value) = sequence_number(&entry?.path(), digits) {
            n = n.max(value);
        }
    }
    loop {
        n = n.checked_add(1).context("Sequence overflow")?;
        let path = parent.join(format!("{n:0digits$}.{ext}"));
        if !path.exists() && !crate::metadata::sidecar(&path).exists() {
            return Ok(path);
        }
    }
}
pub fn conflicts(items: &[MoveItem]) -> bool {
    items
        .iter()
        .any(|i| i.target.exists() || crate::metadata::sidecar(&i.target).exists())
}
#[cfg(test)]
pub fn move_batch(items: Vec<MoveItem>, verify: bool, policy: Conflict) -> MoveReport {
    move_batch_with(items, verify, policy, &MoveControl::default())
}
/// `move_batch` that can be paused and stopped between two images.
pub fn move_batch_with(
    mut items: Vec<MoveItem>,
    verify: bool,
    policy: Conflict,
    control: &MoveControl,
) -> MoveReport {
    let base = control.done.load(Ordering::SeqCst);
    control
        .total
        .fetch_max(base + items.len(), Ordering::SeqCst);
    let mut report = MoveReport::default();
    let result = (|| -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let folder = items[0]
            .target
            .parent()
            .context("No destination")?
            .to_path_buf();
        let lock = folder_lock(&folder)?;
        let _guard = lock;
        if matches!(policy, Conflict::Cancel) && conflicts(&items) {
            report.conflict = items.clone();
            bail!(
                "Name conflict: no files were moved. Choose Skip or Rename in the conflict dialog"
            );
        }
        if let Some(begun) = &control.begun {
            begun();
        }
        let mut journal = None;
        if verify {
            let name = format!(
                ".noirview-move-{}.json",
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
            );
            journal = Some(JournalFile::create(folder.join(name), &items)?);
        }
        let count = items.len();
        // The items' places in the journal: images gone leave `items`.
        let mut places: Vec<usize> = (0..count).collect();
        let mut idx = 0;
        // How many times the image at `idx` was copied anew.
        let mut recopied = 0;
        while idx < items.len() {
            // Between two images: each is moved whole or not at all.
            while control.paused.load(Ordering::SeqCst) && !control.stop.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            if control.stop.load(Ordering::SeqCst) {
                report.stopped = items.len() - idx;
                break;
            }
            let done = base + idx + report.missing;
            control.done.store(done, Ordering::SeqCst);
            // Another window may be saving a keyword or a mark into it.
            let _turn = crate::metadata::turn(&items[idx].source);
            // Deleted or renamed elsewhere meanwhile: the others still go.
            if fs::symlink_metadata(&items[idx].source)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                report.missing += 1;
                items.remove(idx);
                let at = places.remove(idx);
                if let Some(journal) = &mut journal {
                    let step = Step {
                        at,
                        gone: true,
                        ..Default::default()
                    };
                    journal.add(step, false)?;
                }
                continue;
            }
            if items[idx].target.exists() || crate::metadata::sidecar(&items[idx].target).exists() {
                match policy {
                    Conflict::Skip => {
                        report.skipped += 1;
                        items[idx].done = true;
                        if let Some(journal) = &mut journal {
                            let step = Step {
                                at: places[idx],
                                done: true,
                                ..Default::default()
                            };
                            journal.add(step, true)?;
                        }
                        idx += 1;
                        continue;
                    }
                    Conflict::Rename => {
                        let mut target = next_name(&items[idx].target)?;
                        while items
                            .iter()
                            .enumerate()
                            .any(|(j, i)| j != idx && i.target.file_stem() == target.file_stem())
                        {
                            target = next_name(&target)?;
                        }
                        if let Some(journal) = &mut journal {
                            let step = Step {
                                at: places[idx],
                                target: Some(target.clone()),
                                ..Default::default()
                            };
                            journal.add(step, true)?;
                        }
                        items[idx].target = target;
                    }
                    Conflict::Cancel => {
                        report.conflict = items[idx..].to_vec();
                        bail!(
                            "A file appeared at the destination during the move. Source preserved"
                        );
                    }
                }
            }
            let i = &items[idx];
            let copied_as = fs::metadata(&i.source).ok().and_then(|now| stamp(&now));
            if let Err(e) = safe_copy(&i.source, &i.target, verify) {
                if e.downcast_ref::<std::io::Error>()
                    .map(|e| e.kind() == std::io::ErrorKind::AlreadyExists)
                    .unwrap_or(false)
                {
                    report.conflict = items[idx..].to_vec();
                }
                return Err(e.context(format!(
                    "The image could not be moved: {}",
                    i.source.display()
                )));
            }
            let source_side = crate::metadata::sidecar(&i.source);
            let target_side = crate::metadata::sidecar(&i.target);
            let has_side = source_side.exists();
            if has_side {
                if let Err(e) = safe_copy(&source_side, &target_side, verify) {
                    // Both are where they were: no second copy is left.
                    let _ = remove(&i.target);
                    return Err(e.context(format!(
                        "The keyword file (.xmp) could not be copied, so the image was not moved: {}",
                        i.source.display()
                    )));
                }
            }
            if let Some(copied) = &control.copied {
                copied(&i.source, &i.target);
            }
            // Saved again by another program since it was copied: that is what
            // is moved, so it is copied anew.
            let now = fs::metadata(&i.source).ok().and_then(|now| stamp(&now));
            if now.is_some() && now != copied_as && recopied < 3 {
                recopied += 1;
                remove(&i.target)?;
                if has_side {
                    remove(&target_side)?;
                }
                continue;
            }
            recopied = 0;
            // Removed by another program since it was copied (its folder is
            // there, so the drive is too): the copy is the image now.
            let gone = |e: &std::io::Error| {
                e.kind() == std::io::ErrorKind::NotFound
                    && i.source.parent().is_some_and(Path::is_dir)
            };
            let removed = match remove(&i.source) {
                Err(e) if gone(&e) => Ok(()),
                other => other,
            };
            if let Err(e) = removed {
                if i.source.exists() {
                    // Not moved (open in another program): no second copy
                    // is left at the destination.
                    if let Some(copied) = &control.copied {
                        copied(&i.target, &i.source);
                    }
                    let _ = remove(&i.target);
                    if has_side {
                        let _ = remove(&target_side);
                    }
                }
                return Err(anyhow::Error::new(e).context(format!(
                    "The image could not be removed from its folder, so it was not moved (is it open in another program?): {}",
                    i.source.display()
                )));
            }
            // Moved from here on, whatever happens to the keyword file.
            report.moved.push((i.source.clone(), i.target.clone()));
            if has_side && source_side.exists() {
                remove(&source_side).with_context(|| {
                    format!(
                        "The image was moved, but its keyword file (.xmp) could not be removed from {}",
                        source_side.display()
                    )
                })?;
            }
            items[idx].done = true;
            if let Some(journal) = &mut journal {
                let step = Step {
                    at: places[idx],
                    done: true,
                    ..Default::default()
                };
                journal.add(step, false)?;
            }
            idx += 1;
        }
        if let Some(journal) = journal {
            journal.remove()?;
        }
        if report.stopped == 0 {
            control.done.store(base + count, Ordering::SeqCst);
        }
        Ok(())
    })();
    if let Err(e) = result {
        report.error = Some(format!("{e:#}"));
    }
    report
}
/// A destination folder's move lock: held while files are moved or
/// recovered there; the lock file is removed afterwards.
struct FolderLock {
    file: Option<fs::File>,
    path: PathBuf,
}
impl Drop for FolderLock {
    fn drop(&mut self) {
        // Closing releases the lock; another instance may have taken it
        // meanwhile, so a failed removal is fine.
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}
/// Explicit recovery checks content before completing an interrupted move.
fn folder_lock(folder: &Path) -> Result<FolderLock> {
    let path = folder.join(".noirview-move.lock");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    file.try_lock_exclusive()
        .context("Another NoirView instance is moving or recovering files in this folder")?;
    Ok(FolderLock {
        file: Some(file),
        path,
    })
}
///
/// Returns the images now at the destination, also those that got there
/// before the move was cut short (nothing has told of them), and what could
/// not be recovered: one interrupted move does not hold back the others.
pub fn recover(folder: &Path) -> (Vec<(PathBuf, PathBuf)>, Vec<String>) {
    let mut moved = vec![];
    let mut errors = vec![];
    let mut all = || -> Result<()> {
        let _lock = folder_lock(folder)?;
        for journal in journals(folder)? {
            if let Err(e) = recover_journal(&journal, &mut moved) {
                errors.push(format!("{e:#}"));
            }
        }
        // The copy that was not finished: nobody else copies here now.
        for entry in fs::read_dir(folder)?.flatten() {
            if (entry.file_name().to_str()).is_some_and(|n| n.starts_with(COPYING)) {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    };
    if let Err(e) = all() {
        errors.push(format!("{}: {e:#}", folder.display()));
    }
    (moved, errors)
}
/// The journals of interrupted moves in a destination folder.
pub fn journals(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut found = vec![];
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(".noirview-move-") && n.ends_with(".json"))
        {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}
/// Whether a move into `folder` was cut short: its journal is there, and
/// nobody is moving images there now.
pub fn interrupted(folder: &Path) -> bool {
    journals(folder).is_ok_and(|found| !found.is_empty()) && folder_lock(folder).is_ok()
}
fn recover_journal(path: &Path, moved: &mut Vec<(PathBuf, PathBuf)>) -> Result<()> {
    let items = JournalFile::read(path)?;
    // In neither place any more: nothing to recover, and no reason to hold
    // back the others or to ask again at every start.
    let mut gone = vec![];
    for i in &items {
        if i.done {
            // Moved before the interruption (one left out by Skip still has
            // its source).
            if !i.source.exists() && i.target.exists() {
                moved.push((i.source.clone(), i.target.clone()));
            }
            continue;
        }
        let source_side = crate::metadata::sidecar(&i.source);
        let target_side = crate::metadata::sidecar(&i.target);
        if !i.source.exists() {
            if !i.target.exists() {
                // Its folder out of reach (a drive taken out): kept, to be
                // tried again.
                ensure!(
                    i.source.parent().is_some_and(Path::is_dir),
                    "The folder is not available: {}",
                    i.source.display()
                );
                gone.push(i.source.display().to_string());
                continue;
            }
            if source_side.exists() {
                if target_side.exists() {
                    ensure!(
                        hash(&source_side)? == hash(&target_side)?,
                        "Recovery sidecar mismatch; files preserved"
                    );
                } else {
                    safe_copy(&source_side, &target_side, true)?;
                }
                remove(&source_side)?;
            }
            moved.push((i.source.clone(), i.target.clone()));
            continue;
        }
        if i.target.exists() {
            ensure!(
                hash(&i.source)? == hash(&i.target)?,
                "Recovery found different contents; files preserved: {}",
                i.source.display()
            );
        } else {
            safe_copy(&i.source, &i.target, true)?;
        }
        if source_side.exists() {
            if target_side.exists() {
                ensure!(
                    hash(&source_side)? == hash(&target_side)?,
                    "Sidecar contents differ"
                );
            } else {
                safe_copy(&source_side, &target_side, true)?;
            }
        }
        remove(&i.source)?;
        moved.push((i.source.clone(), i.target.clone()));
        if source_side.exists() {
            remove(&source_side)?;
        }
    }
    remove(path)?;
    ensure!(
        gone.is_empty(),
        "No longer in their folder nor at the destination:\n{}",
        gone.join("\n")
    );
    Ok(())
}
pub fn recycle(paths: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let mut done = vec![];
    let mut errors = vec![];
    // Many at a time: on Windows each call is an operation of the shell's.
    for some in paths.chunks(100) {
        let (there, gone): (Vec<PathBuf>, Vec<PathBuf>) =
            some.iter().cloned().partition(|p| p.exists());
        let together = there.len() > 1;
        if together && trash::delete_all(with_sidecars(&there)).is_ok() {
            done.extend(there);
        } else {
            // One by one, to tell which cannot be deleted and why.
            for p in &there {
                if !together || p.exists() {
                    recycle_one(p, &mut done, &mut errors);
                    continue;
                }
                // This one went before another failed.
                let side = crate::metadata::sidecar(p);
                if side.exists() {
                    let _ = trash::delete(side);
                }
                done.push(p.clone());
            }
        }
        for p in &gone {
            recycle_one(p, &mut done, &mut errors);
        }
    }
    (done, errors)
}
fn with_sidecars(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut all = Vec::with_capacity(paths.len());
    for p in paths {
        all.push(p.clone());
        let side = crate::metadata::sidecar(p);
        if side.exists() {
            all.push(side);
        }
    }
    all
}
fn recycle_one(p: &Path, done: &mut Vec<PathBuf>, errors: &mut Vec<String>) {
    let p = p.to_path_buf();
    let there = p.exists();
    match trash::delete_all(with_sidecars(std::slice::from_ref(&p))) {
        Ok(_) => done.push(p),
        // The image went, its keyword file did not.
        Err(e) if there && !p.exists() => {
            let side = crate::metadata::sidecar(&p);
            if side.exists() {
                errors.push(format!(
                    "{}: not moved to the Recycle Bin: {}",
                    side.display(),
                    bin_reason(&e, &side)
                ));
            }
            done.push(p);
        }
        Err(_) if !p.exists() => errors.push(format!(
            "The image is no longer in its folder: {}",
            p.display()
        )),
        Err(e) => errors.push(format!(
            "{}: not moved to the Recycle Bin: {}",
            p.display(),
            bin_reason(&e, &p)
        )),
    }
}
/// Why the Recycle Bin did not take or give the image at `path`, in words
/// (the library's own text of an error is for programmers).
fn bin_reason(error: &trash::Error, path: &Path) -> String {
    let told = match error {
        trash::Error::Os { description, .. } | trash::Error::Unknown { description } => description,
        trash::Error::CouldNotAccess { .. } => {
            return "it cannot be reached, or there is no permission to change it".into()
        }
        trash::Error::RestoreCollision { .. } => return "a file with this name exists".into(),
        #[cfg(all(unix, not(target_os = "macos")))]
        trash::Error::FileSystem { source, .. } => return source.to_string(),
        _ => return error.to_string(),
    };
    let told = told.trim();
    let told = told.strip_prefix("windows error: ").unwrap_or(told);
    // Its path is told already.
    let path = path.display().to_string();
    told.strip_prefix(path.as_str())
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(told)
        .to_owned()
}
/// Moves `paths` (and their sidecars) back from the Recycle Bin: for each,
/// the newest trashed item with that original path deleted at `since`
/// (Unix seconds, a few seconds' slack) or later. Returns the restored
/// images (those that are back already too) and an error line per image that
/// could not be restored.
pub fn restore_deleted(paths: &[PathBuf], since: i64) -> (Vec<PathBuf>, Vec<String>) {
    // On Windows first straight from the drive's Recycle Bin folder: listing
    // the whole Recycle Bin through the shell (below) can take minutes.
    #[cfg(windows)]
    let (mut fast, paths) = {
        let (done, rest) = restore_from_bins(&recycle_bin_folders(paths), paths, since);
        (done, rest)
    };
    #[cfg(not(windows))]
    let mut fast: Vec<PathBuf> = vec![];
    #[cfg(windows)]
    let paths = &paths[..];
    if paths.is_empty() {
        return (fast, vec![]);
    }
    let (done, errors) = restore_through_trash(paths, since);
    fast.extend(done);
    (fast, errors)
}
/// The original path and deletion time (Unix seconds) in a Windows Recycle
/// Bin `$I` file (format 1: Vista / 7, 2: Windows 8 and later).
#[cfg(any(windows, test))]
fn recycle_info(bytes: &[u8]) -> Option<(PathBuf, i64)> {
    let u64_at = |at: usize| Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?));
    let version = u64_at(0)?;
    let filetime = u64_at(16)?;
    let wide: Vec<u16> = match version {
        1 => bytes.get(24..24 + 520)?,
        2 => {
            let chars = u32::from_le_bytes(bytes.get(24..28)?.try_into().ok()?) as usize;
            bytes.get(28..28 + chars.checked_mul(2)?)?
        }
        _ => return None,
    }
    .as_chunks::<2>()
    .0
    .iter()
    .map(|c| u16::from_le_bytes(*c))
    .take_while(|c| *c != 0)
    .collect();
    let path = String::from_utf16(&wide).ok()?;
    // Windows FILETIME: 100 ns steps since 1601.
    let unix = (filetime as i64 - 116_444_736_000_000_000) / 10_000_000;
    (!path.is_empty()).then(|| (PathBuf::from(path), unix))
}
/// Moves back the newest `$R` file of each path (and its sidecar) deleted at
/// `since` or later, from these Recycle Bin folders, removing its `$I` record.
/// Returns the images restored and those not found there (for the slower way).
#[cfg(any(windows, test))]
fn restore_from_bins(
    bins: &[PathBuf],
    paths: &[PathBuf],
    since: i64,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    // By the original path: the bin may hold thousands, and so may `paths`.
    let mut records: HashMap<PathBuf, Vec<(i64, PathBuf, PathBuf)>> = HashMap::new();
    for bin in bins {
        let Ok(entries) = fs::read_dir(bin) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix("$I") else {
                continue;
            };
            let Some((original, at)) = fs::read(e.path()).ok().and_then(|b| recycle_info(&b))
            else {
                continue;
            };
            if at >= since - 5 {
                let data = bin.join(format!("$R{rest}"));
                (records.entry(path_key(&original)).or_default()).push((at, e.path(), data));
            }
        }
    }
    let newest = |wanted: &Path| {
        (records.get(&path_key(wanted)).into_iter().flatten())
            .filter(|(_, _, data)| data.exists())
            .max_by_key(|(at, _, _)| *at)
    };
    let mut done = vec![];
    let mut rest = vec![];
    for p in paths {
        let Some((_, info, data)) = newest(p).filter(|_| !p.exists()) else {
            rest.push(p.clone());
            continue;
        };
        if fs::rename(data, p).is_err() {
            rest.push(p.clone());
            continue;
        }
        let _ = fs::remove_file(info);
        let side = crate::metadata::sidecar(p);
        if let Some((_, info, data)) = newest(&side).filter(|_| !side.exists()) {
            if fs::rename(data, &side).is_ok() {
                let _ = fs::remove_file(info);
            }
        }
        done.push(p.clone());
    }
    (done, rest)
}
/// What the Recycle Bin has of `folder`.
#[cfg(all(windows, test))]
pub fn binned_from(folder: &Path) -> impl Iterator<Item = PathBuf> {
    let mut found = vec![];
    for bin in recycle_bin_folders(&[folder.to_path_buf()]) {
        for e in fs::read_dir(&bin).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let record = fs::read(e.path()).ok().and_then(|b| recycle_info(&b));
            if let (Some(rest), Some((from, _))) = (name.strip_prefix("$I"), record) {
                let data = bin.join(format!("$R{rest}"));
                if crate::model::plain_path(&from).starts_with(folder) && data.exists() {
                    found.push(data);
                }
            }
        }
    }
    found.into_iter()
}
/// The Recycle Bin folders (one per user) on the drives of `paths`.
#[cfg(windows)]
fn recycle_bin_folders(paths: &[PathBuf]) -> Vec<PathBuf> {
    use std::path::Component;
    let mut roots: Vec<PathBuf> = paths
        .iter()
        .filter_map(|p| match p.components().next() {
            Some(Component::Prefix(prefix)) => {
                // "D:" + "\" (join would replace the path with the root).
                let mut root = prefix.as_os_str().to_os_string();
                root.push("\\");
                Some(PathBuf::from(root))
            }
            _ => None,
        })
        .collect();
    roots.sort();
    roots.dedup();
    roots
        .into_iter()
        .filter_map(|root| fs::read_dir(root.join("$Recycle.Bin")).ok())
        .flat_map(|dirs| dirs.flatten().map(|d| d.path()))
        .filter(|d| d.is_dir())
        .collect()
}
/// Restores through the trash crate (the shell's view of the Recycle Bin).
fn restore_through_trash(paths: &[PathBuf], since: i64) -> (Vec<PathBuf>, Vec<String>) {
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    {
        let items = match trash::os_limited::list() {
            Ok(items) => items,
            Err(e) => {
                return (
                    vec![],
                    vec![format!(
                        "Cannot read the Recycle Bin: {}",
                        bin_reason(&e, Path::new(""))
                    )],
                )
            }
        };
        let items = Trashed::new(items, since);
        let mut done = vec![];
        let mut errors = vec![];
        for p in paths {
            // A keyword file already there (saved meanwhile) stays.
            let side = crate::metadata::sidecar(p);
            let mut wanted = vec![p.clone()];
            if !side.exists() {
                wanted.push(side);
            }
            let picked = items.newest(&wanted);
            if !picked.iter().any(|i| same_path(&i.original_path(), p)) {
                // Back already, by another window or Windows Explorer.
                if p.exists() {
                    done.push(p.clone());
                } else {
                    errors.push(format!("{}: not in the Recycle Bin", p.display()));
                }
                continue;
            }
            if p.exists() {
                errors.push(format!("{}: a file with this name exists", p.display()));
                continue;
            }
            match trash::os_limited::restore_all(picked) {
                Ok(()) => done.push(p.clone()),
                Err(e) => errors.push(format!(
                    "{}: not restored from the Recycle Bin: {}",
                    p.display(),
                    bin_reason(&e, p)
                )),
            }
        }
        (done, errors)
    }
    #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
    {
        let _ = (paths, since);
        (
            vec![],
            vec!["Restoring from the Recycle Bin is not supported here".into()],
        )
    }
}
/// The trashed items deleted at `since` or later (5 s slack for clock
/// rounding), by their original path.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
struct Trashed(HashMap<PathBuf, Vec<trash::TrashItem>>);
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
impl Trashed {
    fn new(items: Vec<trash::TrashItem>, since: i64) -> Self {
        let mut by_path: HashMap<_, Vec<_>> = HashMap::new();
        for item in items {
            if item.time_deleted >= since - 5 {
                let key = path_key(&item.original_path());
                by_path.entry(key).or_default().push(item);
            }
        }
        Self(by_path)
    }
    /// For each wanted path, the newest item.
    fn newest(&self, wanted: &[PathBuf]) -> Vec<trash::TrashItem> {
        wanted
            .iter()
            .filter_map(|w| {
                let items = self.0.get(&path_key(w))?;
                items.iter().max_by_key(|i| i.time_deleted).cloned()
            })
            .collect()
    }
}
/// Paths as Windows compares them: case-insensitive, without `\\?\`.
fn path_key(p: &Path) -> PathBuf {
    if cfg!(windows) {
        let s = crate::model::shown_path(p).replace('/', "\\");
        s.to_lowercase().into()
    } else {
        p.to_path_buf()
    }
}
fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_image_removed_elsewhere_right_after_it_was_copied_is_moved() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        let files: Vec<_> = ["a.jpg", "b.jpg"].map(|n| dir.path().join(n)).into();
        for file in &files {
            fs::write(file, file.file_name().unwrap().as_encoded_bytes()).unwrap();
            fs::write(crate::metadata::sidecar(file), b"<x/>").unwrap();
        }
        let control = MoveControl {
            copied: Some(Box::new(|from: &Path, _: &Path| {
                if from.ends_with("a.jpg") {
                    fs::remove_file(from).unwrap();
                    fs::remove_file(crate::metadata::sidecar(from)).unwrap();
                }
            })),
            ..Default::default()
        };
        let items = plan(&files, &dest).unwrap();
        let report = move_batch_with(items.clone(), true, Conflict::Cancel, &control);
        assert_eq!((report.error, report.moved.len()), (None, 2));
        for (item, name) in items.iter().zip(["a.jpg", "b.jpg"]) {
            assert_eq!(fs::read(&item.target).unwrap(), name.as_bytes());
            assert!(!item.source.exists());
        }
        assert!(journals(&dest).unwrap().is_empty());
    }
    #[test]
    fn an_image_saved_elsewhere_right_after_it_was_copied_moves_as_it_was_saved() {
        for (verify, saves) in [(false, 1), (true, 2), (true, 9)] {
            let dir = tempfile::tempdir().unwrap();
            let dest = dir.path().join("dest");
            fs::create_dir_all(&dest).unwrap();
            let file = dir.path().join("a.jpg");
            fs::write(&file, b"before").unwrap();
            fs::write(crate::metadata::sidecar(&file), b"<x/>").unwrap();
            let count = std::sync::atomic::AtomicUsize::new(0);
            let control = MoveControl {
                copied: Some(Box::new(move |from: &Path, _: &Path| {
                    let n = count.fetch_add(1, Ordering::SeqCst);
                    if n < saves {
                        fs::write(from, format!("saved {}", "x".repeat(n))).unwrap();
                    }
                })),
                ..Default::default()
            };
            let items = plan(std::slice::from_ref(&file), &dest).unwrap();
            let report = move_batch_with(items.clone(), verify, Conflict::Cancel, &control);
            assert_eq!((report.error, report.moved.len()), (None, 1));
            assert!(!file.exists());
            // (Not for ever: one saved all the time is moved as it was last
            // copied.)
            let now = fs::read_to_string(&items[0].target).unwrap();
            assert_eq!(now, format!("saved {}", "x".repeat(saves.min(3) - 1)));
            assert!(crate::metadata::sidecar(&items[0].target).exists());
            assert_eq!(fs::read_dir(&dest).unwrap().count(), 2);
        }
    }
    #[test]
    fn an_image_gone_before_its_turn_does_not_stop_the_move() {
        for verify in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let (from, to) = (d.path().join("from"), d.path().join("to"));
            fs::create_dir_all(&from).unwrap();
            fs::create_dir_all(&to).unwrap();
            let files: Vec<_> = (0..4).map(|n| from.join(format!("i{n}.jpg"))).collect();
            for f in &files {
                fs::write(f, f.display().to_string()).unwrap();
            }
            let items = plan(&files, &to).unwrap();
            fs::remove_file(&files[1]).unwrap();
            let report = move_batch(items, verify, Conflict::Cancel);
            assert_eq!(report.error, None);
            assert_eq!((report.moved.len(), report.missing), (3, 1));
            assert!(!files[0].exists() && !files[2].exists() && !files[3].exists());
            assert_eq!(fs::read_dir(&to).unwrap().count(), 3, "no journal left");
        }
    }
    #[test]
    fn an_interrupted_move_is_recovered_without_an_image_that_is_gone() {
        let d = tempfile::tempdir().unwrap();
        let (from, to) = (d.path().join("from"), d.path().join("to"));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        let files: Vec<_> = (0..3).map(|n| from.join(format!("i{n}.jpg"))).collect();
        for f in &files {
            fs::write(f, f.display().to_string()).unwrap();
        }
        let items = plan(&files, &to).unwrap();
        fs::remove_file(&files[0]).unwrap();
        let journal = to.join(".noirview-move-1.json");
        fs::write(
            &journal,
            serde_json::to_vec(&Journal { version: 1, items }).unwrap(),
        )
        .unwrap();
        let (moved, errors) = recover(&to);
        assert_eq!((moved.len(), errors.len()), (2, 1), "{errors:?}");
        assert!(errors[0].contains("i0.jpg"));
        assert!(!files[1].exists() && !files[2].exists());
        assert!(!journal.exists(), "asked once, not at every start");
    }
    /// Uses the real Recycle Bin / trash: run by hand
    /// (`cargo test -- --ignored many_images_are_recycled`).
    #[test]
    #[ignore]
    fn many_images_are_recycled_and_come_back() {
        let base = directories::BaseDirs::new().unwrap();
        let d = tempfile::tempdir_in(base.home_dir()).unwrap();
        let images: Vec<PathBuf> = (0..250)
            .map(|i| d.path().join(format!("noirview-recycle-test-{i}.jpg")))
            .collect();
        for p in &images {
            fs::write(p, p.file_name().unwrap().as_encoded_bytes()).unwrap();
        }
        let side = crate::metadata::sidecar(&images[7]);
        fs::write(&side, b"<x/>").unwrap();
        // One gone before: the others go all the same.
        fs::remove_file(&images[120]).unwrap();
        let since = chrono::Utc::now().timestamp();
        let started = std::time::Instant::now();
        let (done, errors) = recycle(&images);
        println!("deleted in {:?}", started.elapsed());
        assert_eq!((done.len(), errors.len()), (249, 1), "{errors:?}");
        assert!(errors[0].contains("no longer in its folder"));
        assert!(images.iter().all(|p| !p.exists()) && !side.exists());
        let started = std::time::Instant::now();
        let (back, errors) = restore_deleted(&done, since);
        println!("restored in {:?}", started.elapsed());
        assert_eq!((back.len(), errors.len()), (249, 0), "{errors:?}");
        for p in &done {
            assert_eq!(
                fs::read(p).unwrap(),
                p.file_name().unwrap().as_encoded_bytes()
            );
        }
        assert!(side.exists());
    }
    /// Uses the real Recycle Bin / trash: run by hand
    /// (`cargo test -- --ignored a_recycled_image_comes_back`).
    #[test]
    #[ignore]
    fn a_recycled_image_comes_back_from_the_trash() {
        let base = directories::BaseDirs::new().unwrap();
        let d = tempfile::tempdir_in(base.home_dir()).unwrap();
        let p = d.path().join("noirview-restore-test.jpg");
        fs::write(&p, b"jpeg").unwrap();
        let since = chrono::Utc::now().timestamp();
        let (done, errors) = recycle(std::slice::from_ref(&p));
        assert_eq!((done.len(), errors.len()), (1, 0), "{errors:?}");
        assert!(!p.exists());
        let (done, errors) = restore_deleted(std::slice::from_ref(&p), since);
        assert_eq!(done, std::slice::from_ref(&p), "{errors:?}");
        assert_eq!(fs::read(&p).unwrap(), b"jpeg");
        // Already back (restored in another window, or Windows Explorer).
        let (done, errors) = restore_deleted(std::slice::from_ref(&p), since);
        assert_eq!(done, std::slice::from_ref(&p), "{errors:?}");
        fs::remove_file(&p).unwrap();
        let (done, errors) = restore_deleted(std::slice::from_ref(&p), since);
        assert!(done.is_empty() && errors.len() == 1);
    }
    #[test]
    fn sequence_names_have_the_chosen_width_and_continue_after_the_highest() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("in");
        let dst = d.path().join("out");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let files: Vec<_> = ["a.jpg", "b.PNG"]
            .iter()
            .map(|n| {
                let p = src.join(n);
                fs::write(&p, b"x").unwrap();
                p
            })
            .collect();
        let names = |items: Vec<MoveItem>| {
            items
                .iter()
                .map(|i| i.target.file_name().unwrap().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(plan_with(&files, &dst, false, 3).unwrap()),
            ["001.jpg", "002.PNG"]
        );
        // Older eight-digit names (and shorter numbers) in the folder: on
        // after the highest; numbers shorter than the width do not count.
        fs::write(dst.join("00000041.jpg"), b"x").unwrap();
        fs::write(dst.join("7.jpg"), b"x").unwrap();
        assert_eq!(
            names(plan_with(&files, &dst, false, 3).unwrap()),
            ["042.jpg", "043.PNG"]
        );
        fs::write(dst.join("999.jpg"), b"x").unwrap();
        assert_eq!(
            names(plan_with(&files, &dst, false, 3).unwrap()),
            ["1000.jpg", "1001.PNG"]
        );
        // A taken sequence name moves on at the same width.
        fs::remove_file(dst.join("999.jpg")).unwrap();
        fs::remove_file(dst.join("00000041.jpg")).unwrap();
        fs::write(dst.join("005.jpg"), b"x").unwrap();
        assert_eq!(
            next_name(&dst.join("005.jpg")).unwrap(),
            dst.join("006.jpg")
        );
    }
    fn info_v2(path: &str, unix: i64) -> Vec<u8> {
        let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut b = vec![];
        b.extend(2u64.to_le_bytes());
        b.extend(1234u64.to_le_bytes());
        b.extend(((unix * 10_000_000 + 116_444_736_000_000_000) as u64).to_le_bytes());
        b.extend((wide.len() as u32).to_le_bytes());
        for c in wide {
            b.extend(c.to_le_bytes());
        }
        b
    }
    #[test]
    fn recycle_bin_records_are_read_in_both_formats() {
        assert_eq!(
            recycle_info(&info_v2(r"D:\Photos\a.jpg", 1_700_000_000)),
            Some((PathBuf::from(r"D:\Photos\a.jpg"), 1_700_000_000))
        );
        let mut v1 = vec![];
        v1.extend(1u64.to_le_bytes());
        v1.extend(5u64.to_le_bytes());
        v1.extend(((1_600_000_000i64 * 10_000_000 + 116_444_736_000_000_000) as u64).to_le_bytes());
        let mut path: Vec<u8> = "C:\\x.png"
            .encode_utf16()
            .flat_map(|c| c.to_le_bytes())
            .collect();
        path.resize(520, 0);
        v1.extend(path);
        assert_eq!(
            recycle_info(&v1),
            Some((PathBuf::from("C:\\x.png"), 1_600_000_000))
        );
        assert_eq!(recycle_info(&[0; 10]), None);
        assert_eq!(recycle_info(&info_v2("", 1)), None);
    }
    #[test]
    fn images_come_back_from_a_recycle_bin_folder_with_their_sidecars() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        let photos = d.path().join("photos");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&photos).unwrap();
        let a = photos.join("a.jpg");
        let side = crate::metadata::sidecar(&a);
        let b = photos.join("b.jpg");
        let record = |id: &str, original: &Path, at: i64, data: &[u8]| {
            fs::write(
                bin.join(format!("$I{id}")),
                info_v2(&original.to_string_lossy(), at),
            )
            .unwrap();
            fs::write(bin.join(format!("$R{id}")), data).unwrap();
        };
        record("OLD.jpg", &a, 100, b"old");
        record("NEW.jpg", &a, 1000, b"new");
        record("SIDE.xmp", &side, 1000, b"xmp");
        record("B.jpg", &b, 50, b"b");
        let (done, rest) =
            restore_from_bins(std::slice::from_ref(&bin), &[a.clone(), b.clone()], 990);
        assert_eq!(done, std::slice::from_ref(&a));
        assert_eq!(
            rest,
            std::slice::from_ref(&b),
            "deleted before the deletion: left for the slow way"
        );
        assert_eq!(fs::read(&a).unwrap(), b"new", "the newest copy");
        assert_eq!(fs::read(&side).unwrap(), b"xmp", "with its sidecar");
        assert!(!bin.join("$INEW.jpg").exists() && !bin.join("$RNEW.jpg").exists());
        assert!(
            bin.join("$IOLD.jpg").exists(),
            "older copies stay in the bin"
        );
        // A file of that name exists: not overwritten.
        record("NEWER.jpg", &a, 2000, b"newer");
        let (done, rest) =
            restore_from_bins(std::slice::from_ref(&bin), std::slice::from_ref(&a), 990);
        assert!(done.is_empty() && rest == [a.clone()]);
        assert_eq!(fs::read(&a).unwrap(), b"new");
    }
    /// A network drive has no Recycle Bin: the image must stay, not be
    /// deleted for good. (This computer's own drive over the network, where
    /// that is allowed.)
    #[cfg(windows)]
    #[test]
    fn an_image_on_a_network_drive_is_not_deleted_for_good() {
        let d = tempfile::tempdir().unwrap();
        let local = d.path().join("a.jpg");
        fs::write(&local, b"image").unwrap();
        let text = crate::model::plain_path(&local)
            .to_string_lossy()
            .into_owned();
        let Some((drive, rest)) = text.split_once(":\\") else {
            panic!("{text}")
        };
        let shared = PathBuf::from(format!(r"\\localhost\{drive}$\{rest}"));
        if !shared.exists() {
            println!("skipped: {} cannot be reached", shared.display());
            return;
        }
        let two = shared.with_file_name("b.jpg");
        fs::write(&two, b"another").unwrap();
        for some in [vec![shared.clone()], vec![shared.clone(), two.clone()]] {
            let (done, errors) = recycle(&some);
            println!("{errors:?}");
            assert_eq!((done.len(), errors.len()), (0, some.len()), "{errors:?}");
            assert!(errors
                .iter()
                .all(|e| e.contains("not moved to the Recycle Bin")));
        }
        assert_eq!(fs::read(&local).unwrap(), b"image");
        assert_eq!(fs::read(&two).unwrap(), b"another");
    }
    #[test]
    fn a_recycle_bin_error_is_told_in_words() {
        let image = Path::new(r"C:\Photos\a.jpg");
        for (error, told) in [
            (
                trash::Error::Os {
                    code: 1,
                    description: r"windows error: C:\Photos\a.jpg: the source is in use by another process (0x80270024)".into(),
                },
                "the source is in use by another process (0x80270024)",
            ),
            (
                trash::Error::Os {
                    code: 1,
                    description: "windows error: Not implemented. (0x80004001)".into(),
                },
                "Not implemented. (0x80004001)",
            ),
            (
                trash::Error::Unknown {
                    description: "Some operations were aborted".into(),
                },
                "Some operations were aborted",
            ),
        ] {
            assert_eq!(bin_reason(&error, image), told);
        }
    }
    #[test]
    fn restoring_picks_the_newest_trashed_copy_since_the_deletion() {
        let item = |dir: &str, name: &str, at: i64| trash::TrashItem {
            id: format!("{dir}/{name}@{at}").into(),
            name: name.into(),
            original_parent: PathBuf::from(dir),
            time_deleted: at,
        };
        let items = vec![
            item("/p", "a.jpg", 100),
            item("/p", "a.jpg", 500),
            item("/p", "a.xmp", 500),
            item("/p", "b.jpg", 200),
            item("/q", "a.jpg", 600),
        ];
        let wanted = [PathBuf::from("/p/a.jpg"), PathBuf::from("/p/a.xmp")];
        let items = Trashed::new(items, 498);
        let picked = items.newest(&wanted);
        let ids: Vec<_> = picked
            .iter()
            .map(|i| i.id.to_string_lossy().into_owned())
            .collect();
        assert_eq!(ids, ["/p/a.jpg@500", "/p/a.xmp@500"]);
        // Deleted before the last deletion: not restored.
        assert!(items.newest(&[PathBuf::from("/p/b.jpg")]).is_empty());
    }
    #[test]
    fn numbering_replaces_entire_stem_preserves_extension_and_continues_max() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("in");
        let dst = d.path().join("out");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("00000010.png"), b"old").unwrap();
        fs::write(dst.join("readme.txt"), b"ignore").unwrap();
        let a = src.join("holiday.photo.JPG");
        let b = src.join("other.png");
        fs::write(&a, b"jpeg data").unwrap();
        fs::write(&b, b"png data").unwrap();
        let items = plan(&[a.clone(), b.clone()], &dst).unwrap();
        assert_eq!(items[0].target.file_name().unwrap(), "00000011.JPG");
        assert_eq!(items[1].target.file_name().unwrap(), "00000012.png");
        let report = move_batch(items, true, Conflict::Cancel);
        assert!(report.error.is_none(), "{:?}", report.error);
        assert_eq!(fs::read(dst.join("00000011.JPG")).unwrap(), b"jpeg data");
        assert!(!a.exists());
        assert!(!b.exists());
    }
    #[test]
    fn a_moved_image_and_its_sidecar_keep_their_dates() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.jpg");
        let target = dir.path().join("to/b.jpg");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        let year = std::time::Duration::from_secs(365 * 24 * 60 * 60);
        let then = std::time::SystemTime::UNIX_EPOCH + year * 50;
        for path in [source.clone(), crate::metadata::sidecar(&source)] {
            fs::write(&path, b"x").unwrap();
            let file = fs::File::options().write(true).open(&path).unwrap();
            let times = fs::FileTimes::new().set_modified(then);
            #[cfg(windows)]
            let times = {
                use std::os::windows::fs::FileTimesExt;
                times.set_created(then - year)
            };
            file.set_times(times).unwrap();
        }
        let dates = |path: &Path| {
            let m = fs::metadata(path).unwrap();
            #[cfg(windows)]
            assert_eq!(m.created().unwrap(), then - year);
            m.modified().unwrap()
        };
        let there = vec![MoveItem {
            source: source.clone(),
            target: target.clone(),
            done: false,
        }];
        let report = move_batch(there, true, Conflict::Cancel);
        assert_eq!((report.moved.len(), report.error), (1, None));
        assert!(!source.exists());
        assert_eq!(dates(&target), then);
        assert_eq!(dates(&crate::metadata::sidecar(&target)), then);
        // And back again.
        let back = vec![MoveItem {
            source: target,
            target: source.clone(),
            done: false,
        }];
        assert_eq!(move_batch(back, false, Conflict::Cancel).moved.len(), 1);
        assert_eq!(dates(&source), then);
    }
    /// The image and its keyword file.
    fn both(path: &Path) -> [PathBuf; 2] {
        [path.to_path_buf(), crate::metadata::sidecar(path)]
    }
    fn protect(path: &Path, on: bool) {
        for path in both(path) {
            let mut now = fs::metadata(&path).unwrap().permissions();
            now.set_readonly(on);
            fs::set_permissions(path, now).unwrap();
        }
    }
    fn protected(path: &Path) -> [bool; 2] {
        both(path).map(|p| fs::metadata(p).unwrap().permissions().readonly())
    }
    #[test]
    fn a_write_protected_image_is_moved_and_stays_protected() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.jpg");
        let target = dir.path().join("to").join("b.jpg");
        fs::create_dir(target.parent().unwrap()).unwrap();
        for path in both(&source) {
            fs::write(path, b"image").unwrap();
        }
        protect(&source, true);
        let items = vec![MoveItem {
            source: source.clone(),
            target: target.clone(),
            done: false,
        }];
        let report = move_batch(items, true, Conflict::Cancel);
        assert_eq!((report.moved.len(), report.error), (1, None));
        assert!(both(&source).iter().all(|p| !p.exists()));
        assert_eq!(protected(&target), [true; 2]);
        // (So that the folder of the test can be removed.)
        protect(&target, false);
    }
    #[test]
    #[ignore = "uses the Recycle Bin"]
    fn a_write_protected_image_is_recycled_and_comes_back() {
        let base = directories::BaseDirs::new().unwrap();
        let dir = tempfile::tempdir_in(base.home_dir()).unwrap();
        let image = dir.path().join("noirview-protected.jpg");
        for path in both(&image) {
            fs::write(path, b"image").unwrap();
        }
        protect(&image, true);
        let since = chrono::Utc::now().timestamp();
        let (done, errors) = recycle(std::slice::from_ref(&image));
        assert_eq!((done.len(), errors), (1, vec![]));
        assert!(both(&image).iter().all(|p| !p.exists()));
        let (done, errors) = restore_deleted(std::slice::from_ref(&image), since);
        assert_eq!((done.len(), errors), (1, vec![]));
        assert_eq!(fs::read(&image).unwrap(), b"image");
        assert_eq!(protected(&image), [true; 2]);
        protect(&image, false);
    }
    #[cfg(windows)]
    #[test]
    fn a_hidden_image_stays_hidden_when_marked_and_copied() {
        use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
        use windows_sys::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN};
        let dir = tempfile::tempdir().unwrap();
        let (here, there) = (dir.path().join("a.png"), dir.path().join("b.png"));
        let hidden = |path: &Path| {
            fs::metadata(path).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
        };
        let pixels = image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]));
        pixels.save(&here).unwrap();
        crate::metadata::write_mark(&here, Some(crate::ratings::Mark::Favorite)).unwrap();
        assert!(!hidden(&here));
        let name: Vec<u16> = here.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: a path that ends in a null.
        assert_ne!(
            unsafe { SetFileAttributesW(name.as_ptr(), FILE_ATTRIBUTE_HIDDEN) },
            0
        );
        assert!(hidden(&here));
        let words = std::collections::BTreeSet::from(["sky".to_string()]);
        crate::metadata::write(&here, &words).unwrap();
        assert!(crate::metadata::read(&here).unwrap().contains("sky"));
        assert!(hidden(&here));
        safe_copy(&here, &there, true).unwrap();
        assert!(hidden(&there));
    }
    /// Longer than the 260 letters that Windows takes as they are.
    #[test]
    fn an_image_with_a_long_path_is_marked_and_moved_as_any() {
        let dir = tempfile::tempdir().unwrap();
        let folder = |name: &str| {
            let folder = dir.path().join(name.repeat(90)).join(name.repeat(90));
            fs::create_dir_all(&folder).unwrap();
            folder.join(format!("{}.png", "p".repeat(100)))
        };
        let (here, there) = (folder("a"), folder("b"));
        let pixels = image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]));
        pixels.save(&here).unwrap();
        let words = std::collections::BTreeSet::from(["sky".to_string()]);
        let check = |path: &Path| {
            let read = crate::metadata::read_all(path).unwrap();
            assert_eq!(read.rating, Some(5), "{path:?}");
            assert!(crate::metadata::read(path).unwrap().contains("sky"));
        };
        crate::metadata::write(&here, &words).unwrap();
        crate::metadata::write_mark(&here, Some(crate::ratings::Mark::Elite)).unwrap();
        check(&here);
        let item = |source: &Path, target: &Path| {
            vec![MoveItem {
                source: source.into(),
                target: target.into(),
                done: false,
            }]
        };
        for (from, to, verify) in [(&here, &there, true), (&there, &here, false)] {
            let report = move_batch(item(from, to), verify, Conflict::Cancel);
            assert_eq!((report.moved.len(), report.error), (1, None));
            assert!(!from.exists());
            check(to);
        }
        // As between two disks.
        safe_copy(&here, &there, true).unwrap();
        check(&there);
        fs::remove_file(&there).unwrap();
        #[cfg(windows)]
        {
            let real = crate::model::real_path(&here);
            assert_eq!(real.file_name(), here.file_name());
            // In the Recycle Bin, or there still and told of.
            let (done, errors) = recycle(std::slice::from_ref(&here));
            println!("long path, recycled {}: {errors:?}", done.len());
            assert_eq!((done.len(), errors.len()), (1 - errors.len(), errors.len()));
            assert_eq!(here.exists(), done.is_empty());
        }
    }
    /// By hand, on Windows: how the Recycle Bin tells where an image with a
    /// long path was, and that it comes back there.
    #[test]
    #[ignore = "uses the Recycle Bin"]
    #[cfg(windows)]
    fn images_with_long_paths_come_back_from_the_recycle_bin() {
        let dir = tempfile::tempdir().unwrap();
        let top = crate::model::real_path(dir.path());
        let mut wrong = vec![];
        for (folders, name) in [(20, 20), (60, 90), (120, 20), (90, 120), (20, 200)] {
            let folder = top
                .join("a folder of ".repeat(20)[..folders].trim())
                .join("b".repeat(folders));
            fs::create_dir_all(&folder).unwrap();
            let images: Vec<PathBuf> = (["", " two", " äö 日本"].iter())
                .map(|more| folder.join(format!("{}{more}.jpeg", "p".repeat(name))))
                .collect();
            for (i, image) in images.iter().enumerate() {
                fs::write(image, format!("image {folders} {name} {i}")).unwrap();
            }
            let since = chrono::Utc::now().timestamp();
            println!("== path of {} letters", images[0].as_os_str().len());
            let (done, errors) = recycle(&images);
            println!("deleted {} {errors:?}", done.len());
            for bin in recycle_bin_folders(&images) {
                for e in fs::read_dir(&bin).into_iter().flatten().flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let record = fs::read(e.path()).ok().and_then(|b| recycle_info(&b));
                    if let (Some(rest), Some((from, at))) = (name.strip_prefix("$I"), record) {
                        if at >= since - 5 {
                            let data = bin.join(format!("$R{rest}"));
                            println!("  {name}: {from:?}, there {}", data.exists());
                        }
                    }
                }
            }
            println!("counted {}", binned_from(&folder).count());
            let (back, errors) = restore_deleted(&images, since);
            println!("back {} {errors:?}", back.len());
            for (i, image) in images.iter().enumerate() {
                let is = fs::read_to_string(image).ok();
                if is != Some(format!("image {folders} {name} {i}")) {
                    wrong.push(format!("{folders} {name} {i}: {is:?}"));
                }
            }
            println!(
                "the folder has {:?}",
                fs::read_dir(&folder)
                    .unwrap()
                    .flatten()
                    .map(|e| e.file_name())
                    .collect::<Vec<_>>()
            );
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }
    #[test]
    fn conflict_never_overwrites_or_removes_source() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("source.jpg");
        let b = d.path().join("00000001.jpg");
        fs::write(&a, b"source").unwrap();
        fs::write(&b, b"existing").unwrap();
        let r = move_batch(
            vec![MoveItem {
                source: a.clone(),
                target: b.clone(),
                done: false,
            }],
            true,
            Conflict::Cancel,
        );
        assert!(r.error.is_some());
        assert_eq!(fs::read(a).unwrap(), b"source");
        assert_eq!(fs::read(b).unwrap(), b"existing");
    }
    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_text_does_not_hold_back_a_move() {
        use std::os::unix::ffi::OsStrExt;
        let odd = std::ffi::OsStr::from_bytes(b"b\xff.png");
        for keep_names in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let dest = dir.path().join("dest");
            fs::create_dir_all(&dest).unwrap();
            let files = ["a.png".as_ref(), odd, "c.png".as_ref()].map(|n| dir.path().join(n));
            for file in &files {
                fs::write(file, file.as_os_str().as_bytes()).unwrap();
            }
            let items = plan_with(&files, &dest, keep_names, 3).unwrap();
            // Cut short before the first image: the others are found again.
            let journal = dest.join(".noirview-move-1.json");
            JournalFile::create(journal, &items).unwrap();
            let (moved, errors) = recover(&dest);
            assert_eq!((moved.len(), errors.len()), (2, 0), "{errors:?}");
            assert!(files[1].exists());
            for (from, to) in moved {
                fs::rename(to, from).unwrap();
            }
            // One of its name is there already.
            fs::write(&items[1].target, "x").unwrap();
            let report = move_batch(items, true, Conflict::Rename);
            assert_eq!((report.error, report.moved.len()), (None, 3));
            for (from, to) in &report.moved {
                assert_eq!(fs::read(to).unwrap(), from.as_os_str().as_bytes());
                assert!(!from.exists());
            }
            assert!(journals(&dest).unwrap().is_empty());
        }
    }
    #[test]
    fn recovery_finishes_verified_copy_with_sidecar() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("source.bmp");
        let b = d.path().join("00000001.bmp");
        fs::write(&a, b"same").unwrap();
        fs::write(&b, b"same").unwrap();
        fs::write(crate::metadata::sidecar(&a), b"tags").unwrap();
        let journal = Journal {
            version: 1,
            items: vec![MoveItem {
                source: a.clone(),
                target: b.clone(),
                done: false,
            }],
        };
        fs::write(
            d.path().join(".noirview-move-test.json"),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        let (moved, errors) = recover(d.path());
        assert_eq!((moved.len(), errors.len()), (1, 0));
        assert!(!a.exists());
        assert_eq!(fs::read(crate::metadata::sidecar(&b)).unwrap(), b"tags");
    }
    #[test]
    fn sequence_names_can_fill_the_free_numbers_first() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        for n in [1, 3, 4, 5, 6, 7] {
            fs::write(dst.path().join(format!("{n}.png")), b"x").unwrap();
        }
        let files: Vec<PathBuf> = ["a.png", "b.jpg", "c.png"]
            .iter()
            .map(|n| {
                let p = src.path().join(n);
                fs::write(&p, b"y").unwrap();
                p
            })
            .collect();
        let names = |items: Vec<MoveItem>| -> Vec<String> {
            items
                .iter()
                .map(|i| i.target.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            names(plan_names(&files, dst.path(), false, 1, true).unwrap()),
            ["2.png", "8.jpg", "9.png"]
        );
        assert_eq!(
            names(plan_names(&files, dst.path(), false, 1, false).unwrap()),
            ["8.png", "9.jpg", "10.png"]
        );
        // An empty destination starts at 1 either way.
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            names(plan_names(&files[..1], empty.path(), false, 3, true).unwrap()),
            ["001.png"]
        );
    }
    /// NoirView ended in the middle of a move: the journal, a line for each
    /// image after the list, tells how far it was.
    #[test]
    fn a_move_cut_short_is_finished_from_its_journal() {
        let d = tempfile::tempdir().unwrap();
        let (from, to) = (d.path().join("from"), d.path().join("to"));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        // As the plan gives it (on Windows the long form).
        let to = to.canonicalize().unwrap();
        let names = ["a", "b", "c", "d", "e", "f"];
        let files: Vec<_> = names.map(|n| from.join(format!("{n}.jpg"))).into();
        for file in &files {
            fs::write(file, file.file_name().unwrap().as_encoded_bytes()).unwrap();
        }
        // The first goes under another name, the second is gone.
        fs::write(to.join("a.jpg"), b"another").unwrap();
        let items = plan_names(&files, &to, true, 1, false).unwrap();
        fs::remove_file(&files[1]).unwrap();
        let sizes = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let (folder, seen) = (to.clone(), sizes.clone());
        let control = MoveControl {
            copied: Some(Box::new(move |from: &Path, _: &Path| {
                let journal = journals(&folder).unwrap().remove(0);
                seen.lock()
                    .unwrap()
                    .push(fs::metadata(journal).unwrap().len());
                // Copied, not yet removed from where it was.
                assert!(!from.ends_with("d.jpg"), "the power goes");
            })),
            ..Default::default()
        };
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            move_batch_with(items, true, Conflict::Rename, &control)
        }));
        assert!(cut.is_err());
        assert!(files[3].exists() && to.join("d.jpg").exists());
        // Not the whole list again for each image.
        let sizes = sizes.lock().unwrap().clone();
        assert!(sizes[2] - sizes[1] < 80, "{sizes:?}");
        // The line being written then, and what the file system made of it.
        let journal = journals(&to).unwrap().remove(0);
        let mut bytes = fs::read(&journal).unwrap();
        bytes.extend(b"{\"at\":3,\"do\0\0\0\0");
        fs::write(&journal, bytes).unwrap();
        fs::write(to.join(format!("{COPYING}1")), b"half").unwrap();
        let (moved, errors) = recover(&to);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(moved.len(), 5);
        assert_eq!(moved[0].1, to.join("a (2).jpg"));
        assert_eq!(fs::read_dir(&from).unwrap().count(), 0);
        // Each image once, the other a.jpg, and no journal.
        assert_eq!(fs::read_dir(&to).unwrap().count(), 6);
        for (source, target) in &moved {
            let name = source.file_name().unwrap().as_encoded_bytes();
            assert_eq!(fs::read(target).unwrap(), name);
        }
    }
    #[test]
    fn recovery_tells_of_images_moved_before_the_interruption() {
        let d = tempfile::tempdir().unwrap();
        let p = |n: &str| d.path().join(n);
        let item = |n: &str, done: bool| MoveItem {
            source: p(&format!("from-{n}.bmp")),
            target: p(&format!("to-{n}.bmp")),
            done,
        };
        // One moved, one left out (Skip), one not reached.
        fs::write(p("to-moved.bmp"), b"1").unwrap();
        fs::write(p("from-skipped.bmp"), b"2").unwrap();
        fs::write(p("to-skipped.bmp"), b"other").unwrap();
        fs::write(p("from-left.bmp"), b"3").unwrap();
        let write = |name: &str, items: Vec<MoveItem>| {
            let journal = Journal { version: 1, items };
            fs::write(p(name), serde_json::to_vec(&journal).unwrap()).unwrap();
        };
        write(
            ".noirview-move-2.json",
            vec![
                item("moved", true),
                item("skipped", true),
                item("left", false),
            ],
        );
        // An earlier one that cannot be recovered does not hold it back.
        // (its folder is out of reach: kept for another try).
        write(
            ".noirview-move-1.json",
            vec![MoveItem {
                source: p("unplugged/from.bmp"),
                target: p("to.bmp"),
                done: false,
            }],
        );
        let (moved, errors) = recover(d.path());
        assert_eq!(
            moved,
            ["moved", "left"].map(|n| {
                let i = item(n, true);
                (i.source, i.target)
            })
        );
        assert_eq!(errors.len(), 1);
        assert!(p("from-skipped.bmp").exists() && !p("from-left.bmp").exists());
        assert_eq!(journals(d.path()).unwrap(), [p(".noirview-move-1.json")]);
    }
    #[cfg(unix)]
    #[test]
    fn an_image_that_cannot_leave_its_folder_leaves_no_copy() {
        use std::os::unix::fs::PermissionsExt;
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let a = source.path().join("a.bmp");
        let b = target.path().join("a.bmp");
        fs::write(&a, b"image").unwrap();
        fs::write(crate::metadata::sidecar(&a), b"tags").unwrap();
        let mode = |m| fs::set_permissions(source.path(), fs::Permissions::from_mode(m)).unwrap();
        mode(0o555);
        // Permissions do not hold the superuser back.
        let refused = fs::File::create(source.path().join("probe")).is_err();
        let told = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let log = told.clone();
        let control = MoveControl {
            copied: Some(Box::new(move |from, to| {
                log.lock()
                    .unwrap()
                    .push((from.to_path_buf(), to.to_path_buf()));
            })),
            ..Default::default()
        };
        let report = if refused {
            let item = MoveItem {
                source: a.clone(),
                target: b.clone(),
                done: false,
            };
            Some(move_batch_with(
                vec![item],
                false,
                Conflict::Cancel,
                &control,
            ))
        } else {
            None
        };
        mode(0o755);
        let Some(report) = report else {
            return;
        };
        assert!(report.moved.is_empty());
        assert!(report.error.unwrap().contains("was not moved"));
        assert!(a.exists() && !b.exists());
        assert!(!crate::metadata::sidecar(&b).exists());
        assert_eq!(*told.lock().unwrap(), [(a.clone(), b.clone()), (b, a)]);
    }
    #[test]
    fn active_move_lock_blocks_recovery_and_releases_after_drop() {
        let dir = tempfile::tempdir().unwrap();
        let lock = folder_lock(dir.path()).unwrap();
        assert_eq!(recover(dir.path()).1.len(), 1);
        drop(lock);
        assert_eq!(recover(dir.path()), (vec![], vec![]));
    }
    #[test]
    fn rename_never_reuses_a_number_from_another_extension() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("original.jpg");
        fs::write(&src, b"source").unwrap();
        let target = d.path().join("00000001.jpg");
        fs::write(&target, b"existing").unwrap();
        fs::write(d.path().join("00000009.png"), b"other").unwrap();
        let report = move_batch(
            vec![MoveItem {
                source: src,
                target: target.clone(),
                done: false,
            }],
            true,
            Conflict::Rename,
        );
        assert!(report.error.is_none());
        assert_eq!(report.moved[0].1.file_name().unwrap(), "00000010.jpg");
        assert!(
            !d.path().join(".noirview-move.lock").exists(),
            "the lock file goes after the move"
        );
        assert_eq!(fs::read(target).unwrap(), b"existing");
    }
    #[test]
    fn a_stopped_move_leaves_the_rest_where_they_were() {
        let d = tempfile::tempdir().unwrap();
        let (a, dest) = (d.path().join("a"), d.path().join("dest"));
        fs::create_dir(&a).unwrap();
        fs::create_dir(&dest).unwrap();
        let files: Vec<_> = (0..3).map(|i| a.join(format!("{i}.jpg"))).collect();
        for f in &files {
            fs::write(f, b"x").unwrap();
        }
        let items = plan_with(&files, &dest, true, 3).unwrap();
        let control = MoveControl::default();
        control.stop.store(true, Ordering::SeqCst);
        let report = move_batch_with(items.clone(), true, Conflict::Cancel, &control);
        assert!(report.error.is_none(), "{:?}", report.error);
        assert_eq!((report.moved.len(), report.stopped), (0, 3));
        assert!(files.iter().all(|f| f.exists()));
        // No journal is left to recover.
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
        // Paused, it waits; let go, it moves them all.
        let control = std::sync::Arc::new(MoveControl::default());
        control.paused.store(true, Ordering::SeqCst);
        let worker = {
            let control = control.clone();
            std::thread::spawn(move || move_batch_with(items, true, Conflict::Cancel, &control))
        };
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(files.iter().all(|f| f.exists()));
        control.paused.store(false, Ordering::SeqCst);
        let report = worker.join().unwrap();
        assert_eq!(report.moved.len(), 3);
        assert_eq!(control.done.load(Ordering::SeqCst), 3);
    }
    /// Images of two folders whose names are one on Windows: both are moved,
    /// without a question in the middle.
    #[test]
    fn names_that_differ_by_letter_case_only_get_a_number() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let files: Vec<_> = [("a", "Été.jpg"), ("b", "été.JPG"), ("c", "ÉTÉ.jpg")]
            .map(|(folder, name)| d.path().join(folder).join(name))
            .into();
        for file in &files {
            fs::create_dir(file.parent().unwrap()).unwrap();
            fs::write(file, file.to_string_lossy().as_bytes()).unwrap();
        }
        let items = plan_with(&files, &dest, true, 3).unwrap();
        let report = move_batch(items, true, Conflict::Cancel);
        assert_eq!((report.moved.len(), report.error), (3, None));
        let names: std::collections::BTreeSet<_> = fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_lowercase())
            .collect();
        assert_eq!(names.len(), 3, "{names:?}");
    }
    #[test]
    fn a_move_tells_of_each_image_while_both_files_are_there() {
        let d = tempfile::tempdir().unwrap();
        let (from, dest) = (d.path().join("from"), d.path().join("dest"));
        for dir in [&from, &dest] {
            fs::create_dir(dir).unwrap();
        }
        fs::write(from.join("a.jpg"), b"a").unwrap();
        let items = plan_with(&[from.join("a.jpg")], &dest, true, 3).unwrap();
        let told = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let list = told.clone();
        let control = MoveControl {
            copied: Some(Box::new(move |from, to| {
                assert!(from.exists() && to.exists());
                list.lock()
                    .unwrap()
                    .push((from.to_path_buf(), to.to_path_buf()));
            })),
            ..Default::default()
        };
        let report = move_batch_with(items, true, Conflict::Cancel, &control);
        assert_eq!(report.moved.len(), 1);
        assert_eq!(*told.lock().unwrap(), report.moved);
    }
    #[test]
    fn original_names_are_kept_and_collisions_get_a_number() {
        let d = tempfile::tempdir().unwrap();
        let (a, b, dest) = (
            d.path().join("a"),
            d.path().join("b"),
            d.path().join("dest"),
        );
        for dir in [&a, &b, &dest] {
            fs::create_dir(dir).unwrap();
        }
        fs::write(a.join("cat.jpg"), b"1").unwrap();
        fs::write(b.join("cat.jpg"), b"2").unwrap();
        fs::write(a.join("dog.png"), b"3").unwrap();
        let files = [a.join("cat.jpg"), b.join("cat.jpg"), a.join("dog.png")];
        let items = plan_with(&files, &dest, true, 3).unwrap();
        let names: Vec<_> = items
            .iter()
            .map(|i| i.target.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["cat.jpg", "cat (2).jpg", "dog.png"]);
        // An existing target: Rename gives the next free " (k)".
        fs::write(dest.join("dog.png"), b"old").unwrap();
        assert!(conflicts(&items));
        let report = move_batch(items, false, Conflict::Rename);
        assert!(report.error.is_none(), "{:?}", report.error);
        assert_eq!(fs::read(dest.join("dog (2).png")).unwrap(), b"3");
        assert_eq!(fs::read(dest.join("dog.png")).unwrap(), b"old");
        assert_eq!(fs::read(dest.join("cat (2).jpg")).unwrap(), b"2");
        // Sequence names still work as before.
        let n = plan(&[b.join("x.jpg")], &dest);
        assert!(n.is_ok());
    }
    #[test]
    fn recovery_cleans_sidecar_after_source_image_was_already_removed() {
        let d = tempfile::tempdir().unwrap();
        let source = d.path().join("gone.bmp");
        let target = d.path().join("00000001.bmp");
        fs::write(&target, b"published").unwrap();
        fs::write(crate::metadata::sidecar(&source), b"keywords").unwrap();
        let journal = Journal {
            version: 1,
            items: vec![MoveItem {
                source: source.clone(),
                target: target.clone(),
                done: false,
            }],
        };
        fs::write(
            d.path().join(".noirview-move-test.json"),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        assert!(recover(d.path()).1.is_empty());
        assert!(!crate::metadata::sidecar(&source).exists());
        assert_eq!(
            fs::read(crate::metadata::sidecar(&target)).unwrap(),
            b"keywords"
        );
    }
}
