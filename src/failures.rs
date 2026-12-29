//! Images NoirView could not read, for the notice and the list in Settings →
//! Performance: thumbnails, first views, keywords and full images, from the
//! viewer, the background pass and the folder watcher.
use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Thumbnail,
    FirstView,
    Keywords,
    Image,
}
impl What {
    pub const ALL: [What; 4] = [
        What::Image,
        What::Thumbnail,
        What::FirstView,
        What::Keywords,
    ];
    pub fn label(self) -> &'static str {
        match self {
            What::Thumbnail => "thumbnails",
            What::FirstView => "first views",
            What::Keywords => "keywords",
            What::Image => "images",
        }
    }
    fn index(self) -> usize {
        self as usize
    }
}
#[derive(Clone, Debug)]
pub struct Failure {
    pub what: What,
    pub path: PathBuf,
    pub reason: String,
}
#[derive(Default)]
struct Log {
    recent: VecDeque<Failure>,
    /// Each image is counted once per kind, however often it fails.
    seen: Option<HashSet<(usize, PathBuf)>>,
    counts: [u64; 4],
}
/// The newest failures kept for the list.
const RECENT: usize = 100;
static LOG: Mutex<Log> = Mutex::new(Log {
    recent: VecDeque::new(),
    seen: None,
    counts: [0; 4],
});
/// Changes with every recorded failure (read without the lock).
static SERIAL: AtomicU64 = AtomicU64::new(0);

pub fn record(what: What, path: &Path, reason: impl std::fmt::Display) {
    let reason = reason.to_string();
    if reported(path, &reason) {
        note(what, path, &reason);
    }
}
/// Whether an image that cannot be read is told of: not one that is gone, nor
/// one still being written. Asks the drive (not for the window's thread).
pub fn reported(path: &Path, reason: &str) -> bool {
    !gone(path, reason) && !still_written(path)
}
/// Puts an image that is to be told of (`reported`) on the list.
pub fn note(what: What, path: &Path, reason: &str) {
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if log
        .seen
        .get_or_insert_with(HashSet::new)
        .insert((what.index(), path.to_path_buf()))
    {
        log.counts[what.index()] += 1;
    }
    // The same image failing again replaces its older entry.
    log.recent.retain(|f| !(f.what == what && f.path == path));
    log.recent.push_front(Failure {
        what,
        path: path.to_path_buf(),
        reason: clean_reason(reason),
    });
    log.recent.truncate(RECENT);
    SERIAL.fetch_add(1, Ordering::Relaxed);
}
/// A file moved, renamed or deleted while it was being read (by NoirView's
/// own Move, for example) is not unreadable.
fn gone(path: &Path, reason: &str) -> bool {
    was_missing(reason) && !path.exists()
}
/// A damaged file can make a decoder panic. That is an error like any other,
/// so that the thread goes on with the next image.
pub fn guarded<T>(work: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("The image is damaged")))
}
/// The file was not there as it was read.
pub fn was_missing(reason: &str) -> bool {
    ["os error 2)", "os error 3)", "No such file or directory"]
        .iter()
        .any(|cause| reason.contains(cause))
}
/// A file changed moments ago may not be whole yet (a generator or a copy
/// still writing it): its failure is not reported. It is read again when it
/// changes or is next needed, and reported if it fails then.
pub const STILL_WRITTEN: std::time::Duration = std::time::Duration::from_secs(10);
fn still_written(path: &Path) -> bool {
    !cfg!(test)
        && std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age < STILL_WRITTEN)
}
/// One line, each part once: decoders repeat their cause after a newline
/// ("Format error …: I/O errors X\n: I/O errors X").
fn clean_reason(text: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in text
        .lines()
        .flat_map(|line| line.split(": "))
        .map(|p| p.trim().trim_start_matches(':').trim())
        .filter(|p| !p.is_empty())
    {
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    parts.join(": ")
}
/// One image's failures: what could not be read, the newest reason.
#[derive(Clone, Debug)]
pub struct FileFailures {
    pub path: PathBuf,
    pub what: Vec<What>,
    pub reason: String,
}
impl FileFailures {
    pub fn kinds(&self) -> String {
        self.what
            .iter()
            .map(|w| w.label())
            .collect::<Vec<_>>()
            .join(", ")
    }
}
/// The newest failures grouped by image, newest image first.
pub fn by_file(recent: &[Failure]) -> Vec<FileFailures> {
    let mut files: Vec<FileFailures> = Vec::new();
    for failure in recent {
        match files.iter_mut().find(|f| f.path == failure.path) {
            Some(file) => {
                if !file.what.contains(&failure.what) {
                    file.what.push(failure.what);
                }
            }
            None => files.push(FileFailures {
                path: failure.path.clone(),
                what: vec![failure.what],
                reason: failure.reason.clone(),
            }),
        }
    }
    files
}
/// The image was read after all (e.g. a copy that was still being written):
/// its failure of this kind leaves the list and the counts.
pub fn resolved(path: &Path, what: What) {
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let known = log
        .seen
        .as_mut()
        .is_some_and(|seen| seen.remove(&(what.index(), path.to_path_buf())));
    if !known {
        return;
    }
    log.counts[what.index()] = log.counts[what.index()].saturating_sub(1);
    log.recent.retain(|f| !(f.what == what && f.path == path));
    SERIAL.fetch_add(1, Ordering::Relaxed);
}
pub fn serial() -> u64 {
    SERIAL.load(Ordering::Relaxed)
}
/// Counts by kind (in `What::ALL` order) and the newest failures first.
pub fn snapshot() -> ([u64; 4], Vec<Failure>) {
    let log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let counts = What::ALL.map(|w| log.counts[w.index()]);
    (counts, log.recent.iter().cloned().collect())
}
/// How many images could not be read (the list has the newest only).
pub fn images() -> usize {
    let log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let paths: HashSet<_> = log.seen.iter().flatten().map(|(_, path)| path).collect();
    paths.len()
}
pub fn clear() {
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    *log = Log::default();
    SERIAL.fetch_add(1, Ordering::Relaxed);
}
/// "2 thumbnails, 1 keywords" for the counts that are not zero.
pub fn describe(counts: [u64; 4]) -> String {
    What::ALL
        .iter()
        .zip(counts)
        .filter(|(_, n)| *n > 0)
        .map(|(w, n)| format!("{n} {}", w.label()))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failures_are_counted_listed_once_per_image_and_described() {
        // Other tests may record failures meanwhile: only these paths count.
        let (a, b) = (
            Path::new("failures-test/a.png"),
            Path::new("failures-test/b.jpg"),
        );
        let before = serial();
        let (old, _) = snapshot();
        record(What::Thumbnail, a, "bad header");
        record(What::Thumbnail, a, "still bad");
        record(What::Keywords, b, "unreadable XMP");
        assert!(serial() >= before + 3);
        assert!(images() >= 2);
        let (counts, recent) = snapshot();
        // The same image failing again is counted once.
        assert!(counts[1] > old[1] && counts[3] > old[3]);
        let ours: Vec<_> = recent
            .iter()
            .filter(|f| f.path.starts_with("failures-test"))
            .collect();
        assert_eq!(ours.len(), 2);
        assert_eq!(
            ours.iter().find(|f| f.path == a).unwrap().reason,
            "still bad"
        );
        assert_eq!(describe([0, 2, 0, 1]), "2 thumbnails, 1 keywords");
        // Moved away while it was read: not an unreadable image.
        let moved = Path::new("failures-test/moved.png");
        record(
            What::Image,
            moved,
            "The system cannot find the file specified. (os error 2)",
        );
        let (_, recent) = snapshot();
        assert!(!recent.iter().any(|f| f.path == moved));
        // Read after all: it leaves the list.
        resolved(b, What::Keywords);
        let (_, recent) = snapshot();
        assert!(!recent.iter().any(|f| f.path == b));
        let files = by_file(&recent);
        let a_file = files.iter().find(|f| f.path == a).unwrap();
        assert_eq!(a_file.what, vec![What::Thumbnail]);
        assert_eq!(
            clean_reason("Format error decoding Jpeg: I/O errors Not enough bytes\n: I/O errors Not enough bytes\n"),
            "Format error decoding Jpeg: I/O errors Not enough bytes"
        );
    }
}
