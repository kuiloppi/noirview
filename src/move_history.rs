//! The moves made with NoirView: when, and each image's place before and
//! after, kept in a file of the data folder (newest last) so that images
//! moved somewhere unexpected can be found again.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const FILE: &str = "move-history.jsonl";
/// The destination folders of moves not ended in order (one a line): where
/// Recover interrupted moves looks for their journals.
const UNDER_WAY: &str = "moves-under-way.txt";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    /// Seconds since 1970 (UTC).
    pub at: i64,
    /// Each image: where it was, and where it went.
    pub items: Vec<(PathBuf, PathBuf)>,
}
impl Record {
    /// The folders the images came from, and went to, each once in order.
    pub fn folders(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut from: Vec<PathBuf> = vec![];
        let mut to: Vec<PathBuf> = vec![];
        for (a, b) in &self.items {
            for (path, list) in [(a, &mut from), (b, &mut to)] {
                if let Some(parent) = path.parent() {
                    if !list.iter().any(|p| p == parent) {
                        list.push(parent.to_path_buf());
                    }
                }
            }
        }
        (from, to)
    }
}

/// A record as it is in the file.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Line {
    at: i64,
    items: Vec<(PathBuf, PathBuf)>,
    /// A checksum of each item (none: written before 0.1.185). Undo moves the
    /// image where the item says: one with a damaged letter would take it to
    /// a folder nobody would look in.
    sums: Vec<u32>,
}
fn sum((from, to): &(PathBuf, PathBuf)) -> u32 {
    let mut crc = crc32fast::Hasher::new();
    crc.update(from.as_os_str().as_encoded_bytes());
    crc.update(&[0]);
    crc.update(to.as_os_str().as_encoded_bytes());
    crc.finalize()
}
impl Line {
    /// (A name that is not text cannot be written down: the others can.)
    fn of(record: &Record) -> Self {
        let mut items = record.items.clone();
        items.retain(|(a, b)| crate::model::savable(a) && crate::model::savable(b));
        Self {
            at: record.at,
            sums: items.iter().map(sum).collect(),
            items,
        }
    }
    /// The record, without the items that are not as they were written.
    fn record(self) -> Option<Record> {
        let mut items = self.items;
        if !self.sums.is_empty() {
            let sums: std::collections::HashSet<u32> = self.sums.into_iter().collect();
            items.retain(|item| sums.contains(&sum(item)));
        }
        (!items.is_empty()).then_some(Record { at: self.at, items })
    }
}

/// One writer at a time: moves end on worker threads, and in other windows.
fn writing() -> impl Sized {
    static WRITING: Mutex<()> = Mutex::new(());
    let here = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    (crate::metadata::turn_of("moves"), here)
}

/// Another program (a virus scanner) can have the file open for a moment.
fn patiently<T>(mut work: impl FnMut() -> Result<T>) -> Result<T> {
    for wait in [20, 50, 100, 200] {
        match work() {
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(wait)),
            done => return done,
        }
    }
    work()
}
/// What the file has (nothing, if there is none yet). An error is told, so
/// that nothing is written over what could not be read.
fn bytes(path: &Path) -> Result<Vec<u8>> {
    patiently(|| match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        read => read.with_context(|| path.display().to_string()),
    })
}
/// The moves kept, oldest first (a damaged line or item is left out).
pub fn read(dir: &Path) -> Vec<Record> {
    kept(dir).unwrap_or_default()
}
fn kept(dir: &Path) -> Result<Vec<Record>> {
    // (Bytes: one damaged letter must not hide the other lines.)
    let data = bytes(&dir.join(FILE))?;
    let records = data
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Line>(line).ok()?.record());
    Ok(records.collect())
}

/// Adds a move, keeping the newest moves of at most `keep` images in all
/// (the newest move whole, however large). `keep` 0: nothing is kept.
pub fn add(dir: &Path, record: Record, keep: usize) -> Result<()> {
    let _writing = writing();
    let path = dir.join(FILE);
    if keep == 0 {
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        return Ok(());
    }
    let mut records = kept(dir)?;
    records.push(record);
    trim(&mut records, keep);
    write(dir, &records)
}

/// The images of the move made at `at` that went back (by where they had
/// gone) leave it; a move with none left goes.
pub fn forget(dir: &Path, at: i64, back: &[PathBuf]) -> Result<()> {
    let _writing = writing();
    let mut records = kept(dir)?;
    // (A set: a move can have tens of thousands of images.)
    let back: std::collections::HashSet<&PathBuf> = back.iter().collect();
    for r in records.iter_mut().filter(|r| r.at == at) {
        r.items.retain(|(_, b)| !back.contains(b));
    }
    records.retain(|r| !r.items.is_empty());
    write(dir, &records)
}

/// The folders with a move that did not end in order.
pub fn under_way(dir: &Path) -> Vec<PathBuf> {
    not_ended(dir).unwrap_or_default()
}
fn not_ended(dir: &Path) -> Result<Vec<PathBuf>> {
    let data = bytes(&dir.join(UNDER_WAY))?;
    let folders = data
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok());
    Ok(folders.collect())
}
/// A move to `folder` starts (`on`), or has ended with no journal left.
pub fn set_under_way(dir: &Path, folder: &Path, on: bool) -> Result<()> {
    let _writing = writing();
    let mut folders = not_ended(dir)?;
    let known = folders.iter().any(|f| f == folder);
    if known == on {
        return Ok(());
    }
    if on {
        folders.push(folder.to_path_buf());
    } else {
        folders.retain(|f| f != folder);
    }
    let path = dir.join(UNDER_WAY);
    if folders.is_empty() {
        return patiently(|| Ok(std::fs::remove_file(&path)?));
    }
    let mut text = String::new();
    for f in &folders {
        text.push_str(&serde_json::to_string(f)?);
        text.push('\n');
    }
    patiently(|| crate::storage::atomic_write(&path, text.as_bytes()))
}

fn write(dir: &Path, records: &[Record]) -> Result<()> {
    let path = dir.join(FILE);
    let mut text = String::new();
    for line in records.iter().map(Line::of) {
        if !line.items.is_empty() {
            text.push_str(&serde_json::to_string(&line)?);
            text.push('\n');
        }
    }
    // Written beside it first, so a cut-off write never loses the history.
    let temporary = dir.join(format!("{FILE}.new"));
    patiently(|| {
        std::fs::write(&temporary, &text)?;
        Ok(std::fs::rename(&temporary, &path)?)
    })
}

/// Forgets every move kept.
pub fn clear(dir: &Path) -> Result<()> {
    let _writing = writing();
    let path = dir.join(FILE);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

/// Leaves the newest moves holding at most `keep` images (at least one).
fn trim(records: &mut Vec<Record>, keep: usize) {
    let mut images = 0;
    let mut first = records.len();
    for (i, r) in records.iter().enumerate().rev() {
        images += r.items.len();
        if images > keep && i + 1 < records.len() {
            break;
        }
        first = i;
    }
    records.drain(..first);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn moved(at: i64, name: &str) -> Record {
        let item = (Path::new("from").join(name), Path::new("to").join(name));
        Record {
            at,
            items: vec![item],
        }
    }
    /// (A link to itself cannot be read, but can be replaced.)
    #[cfg(unix)]
    #[test]
    fn a_history_that_cannot_be_read_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let (file, whole) = (dir.path().join(FILE), dir.path().join("whole"));
        add(dir.path(), moved(1, "a.png"), 100).unwrap();
        std::fs::rename(&file, &whole).unwrap();
        std::os::unix::fs::symlink(FILE, &file).unwrap();
        assert!(add(dir.path(), moved(2, "b.png"), 100).is_err());
        assert!(forget(dir.path(), 1, &["to/a.png".into()]).is_err());
        assert!(std::fs::symlink_metadata(&file).unwrap().is_symlink());
        // Read again a moment later.
        let back = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            std::fs::rename(&whole, &file).unwrap();
        });
        add(dir.path(), moved(2, "b.png"), 100).unwrap();
        back.join().unwrap();
        assert_eq!(read(dir.path()), [moved(1, "a.png"), moved(2, "b.png")]);
    }
    #[cfg(windows)]
    #[test]
    fn a_history_another_program_has_open_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        add(dir.path(), moved(1, "a.png"), 100).unwrap();
        for n in 2..6 {
            let mut alone = std::fs::OpenOptions::new();
            let file = alone.read(true).share_mode(0).open(dir.path().join(FILE));
            let other = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(100));
                drop(file.unwrap());
            });
            add(dir.path(), moved(n, "b.png"), 100).unwrap();
            other.join().unwrap();
            assert_eq!(read(dir.path()).len(), n as usize);
        }
    }
    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_text_leaves_the_other_images_in_the_history() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let bad = PathBuf::from(std::ffi::OsStr::from_bytes(b"to/\xff.png"));
        let mut record = moved(1, "a.png");
        record.items.push(("from/x.png".into(), bad.clone()));
        add(dir.path(), record, 100).unwrap();
        let mut record = moved(2, "b.png");
        record.items = vec![("from/x.png".into(), bad)];
        add(dir.path(), record, 100).unwrap();
        assert_eq!(read(dir.path()), [moved(1, "a.png")]);
    }
    #[test]
    fn folders_with_a_move_under_way_are_remembered_until_it_ends() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (Path::new("/photos/ä"), Path::new("/other"));
        set_under_way(d.path(), a, true).unwrap();
        set_under_way(d.path(), b, true).unwrap();
        set_under_way(d.path(), a, true).unwrap();
        assert_eq!(under_way(d.path()), [a, b]);
        set_under_way(d.path(), a, false).unwrap();
        assert_eq!(under_way(d.path()), [b]);
        set_under_way(d.path(), b, false).unwrap();
        assert!(under_way(d.path()).is_empty());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }
    fn record(at: i64, n: usize) -> Record {
        Record {
            at,
            items: (0..n)
                .map(|i| {
                    (
                        PathBuf::from(format!("/from/{at}/{i}.jpg")),
                        PathBuf::from(format!("/to/{i:04}.jpg")),
                    )
                })
                .collect(),
        }
    }
    /// One damaged letter: the image would be moved back to a folder that
    /// never was.
    #[test]
    fn a_damaged_place_is_left_out_and_the_others_stay() {
        let dir = tempfile::tempdir().unwrap();
        add(dir.path(), record(1, 3), 100).unwrap();
        add(dir.path(), record(2, 2), 100).unwrap();
        let file = dir.path().join(FILE);
        let whole = std::fs::read(&file).unwrap();
        let written = read(dir.path());
        assert_eq!(written, [record(1, 3), record(2, 2)]);
        let mut left = 0;
        // (Two lines made one are both unreadable.)
        for at in (0..whole.len()).filter(|at| whole[*at] != b'\n') {
            let mut data = whole.clone();
            data[at] ^= 0x10;
            std::fs::write(&file, data).unwrap();
            let now = read(dir.path());
            for item in now.iter().flat_map(|r| &r.items) {
                assert!(
                    written.iter().any(|r| r.items.contains(item)),
                    "byte {at}: {item:?}"
                );
            }
            // The other move is as it was.
            assert!(now.iter().any(|r| written.contains(r)), "byte {at}");
            left += usize::from(now.len() == 2 && now != written);
        }
        assert!(left > 50, "{left}");
        // A file written by an earlier version.
        let old = r#"{"at":7,"items":[["/from/a.jpg","/to/a.jpg"]]}"#;
        std::fs::write(&file, format!("{old}\n")).unwrap();
        let kept = read(dir.path());
        assert_eq!((kept[0].at, kept[0].items.len()), (7, 1));
        add(dir.path(), record(8, 1), 100).unwrap();
        assert_eq!(read(dir.path())[0], kept[0]);
    }
    #[test]
    fn the_newest_moves_are_kept_up_to_the_number_of_images_chosen() {
        let dir = tempfile::tempdir().unwrap();
        add(dir.path(), record(1, 3), 5).unwrap();
        add(dir.path(), record(2, 2), 5).unwrap();
        assert_eq!(read(dir.path()).len(), 2);
        // Over five images: the oldest move goes.
        add(dir.path(), record(3, 2), 5).unwrap();
        let kept: Vec<_> = read(dir.path()).iter().map(|r| r.at).collect();
        assert_eq!(kept, vec![2, 3]);
        // A move larger than the limit is kept whole, alone.
        add(dir.path(), record(4, 9), 5).unwrap();
        let kept = read(dir.path());
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].items.len(), 9);
        let (from, to) = kept[0].folders();
        assert_eq!(from, vec![PathBuf::from("/from/4")]);
        assert_eq!(to, vec![PathBuf::from("/to")]);
        // Off: the history goes.
        add(dir.path(), record(5, 1), 0).unwrap();
        assert!(read(dir.path()).is_empty());
        assert!(!dir.path().join(FILE).exists());
        // Clear forgets every move.
        add(dir.path(), record(6, 2), 10).unwrap();
        assert_eq!(read(dir.path()).len(), 1);
        clear(dir.path()).unwrap();
        assert!(read(dir.path()).is_empty());
        // Images moved back leave their move; a move with none left goes.
        add(dir.path(), record(7, 3), 10).unwrap();
        add(dir.path(), record(8, 1), 10).unwrap();
        forget(dir.path(), 7, &[PathBuf::from("/to/0001.jpg")]).unwrap();
        let kept = read(dir.path());
        assert_eq!(kept[0].items.len(), 2);
        forget(dir.path(), 8, &[PathBuf::from("/to/0000.jpg")]).unwrap();
        assert_eq!(read(dir.path()).len(), 1);
    }
}
