//! The mark of a start that has not drawn yet, or only just. If the program
//! ends so, the next start sees it and takes other graphics. Each window has its
//! own mark, locked while it starts: windows opened at the same time do not
//! take each other's for a failure.
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Duration,
};

const NAME: &str = "backend-trying";
/// How long after its first frame a window's graphics are known to work.
const WORKS_AFTER: Duration = Duration::from_millis(1500);
/// This window's own mark.
static OWN: Mutex<Option<Mark>> = Mutex::new(None);
static DRAWN: AtomicBool = AtomicBool::new(false);

struct Mark {
    path: PathBuf,
    // Locked: Windows lets go of it however the program ends.
    file: File,
}
impl Mark {
    fn new(data: &Path, name: u32, chosen: &str) -> std::io::Result<Self> {
        let path = data.join(format!("{NAME}-{name}"));
        // Under its name only when locked: another start may look just now.
        let first = data.join(format!("backend-starting-{name}"));
        let mut file = File::create(&first)?;
        let ready = fs2::FileExt::try_lock_exclusive(&file)
            .and_then(|()| file.write_all(chosen.as_bytes()))
            .and_then(|()| std::fs::rename(&first, &path));
        if let Err(e) = ready {
            let _ = std::fs::remove_file(first);
            return Err(e);
        }
        Ok(Self { path, file })
    }
    fn remove(self) {
        // (Before the lock is let go of.)
        let _ = std::fs::remove_file(&self.path);
        drop(self.file);
    }
}

/// Whether an earlier start with the graphics `chosen` ended before they were
/// known to work. The marks left are cleared away.
pub fn failed(data: &Path, chosen: &str) -> bool {
    let mut failed = false;
    for entry in std::fs::read_dir(data).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with(NAME) {
            continue;
        }
        let path = entry.path();
        let Ok(mut file) = File::options().read(true).write(true).open(&path) else {
            continue;
        };
        if fs2::FileExt::try_lock_exclusive(&file).is_err() {
            // Another window, starting just now.
            continue;
        }
        let mut tried = String::new();
        let _ = file.read_to_string(&mut tried);
        failed |= tried == chosen;
        Mark { path, file }.remove();
    }
    failed
}
/// This window starts with the graphics `chosen`.
pub fn begin(data: &Path, chosen: &str) {
    *OWN.lock().unwrap() = Mark::new(data, std::process::id(), chosen).ok();
}
/// This window has drawn. The graphics work, unless they fail in the first
/// moments (a device lost at once, say).
pub fn drawn() {
    if !DRAWN.swap(true, Ordering::Relaxed) {
        std::thread::spawn(|| {
            std::thread::sleep(WORKS_AFTER);
            clear();
        });
    }
}
fn clear() {
    let mark = OWN.lock().unwrap().take();
    if let Some(mark) = mark {
        mark.remove();
    }
}
/// This window was closed: its graphics worked if it had drawn.
pub fn closed() {
    if has_drawn() {
        clear();
    }
}
/// This window ends because of an error. Whether that may be the graphics'
/// fault: its mark is then left for the next start.
pub fn ended() -> bool {
    OWN.lock().unwrap().take().is_some()
}

/// Whether this window has drawn anything.
pub fn has_drawn() -> bool {
    DRAWN.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_start_that_ended_without_drawing_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        assert!(!failed(data, "OpenGL"));
        // Two windows opened at the same time.
        let first = Mark::new(data, 1, "OpenGL").unwrap();
        assert!(!failed(data, "OpenGL"));
        let second = Mark::new(data, 2, "OpenGL").unwrap();
        assert!(!failed(data, "OpenGL"));
        // One draws, the other ends without.
        first.remove();
        assert!(!failed(data, "OpenGL"));
        drop(second);
        assert!(failed(data, "OpenGL"));
        // Told once, and nothing is left behind.
        assert!(!failed(data, "OpenGL"));
        assert_eq!(std::fs::read_dir(data).unwrap().count(), 0);
        // Another choice since is not to blame.
        drop(Mark::new(data, 3, "vulkan").unwrap());
        assert!(!failed(data, "dx12"));
        // The mark of an older version.
        std::fs::write(data.join("backend-trying"), "dx12").unwrap();
        assert!(failed(data, "dx12"));
        assert_eq!(std::fs::read_dir(data).unwrap().count(), 0);
    }
}
