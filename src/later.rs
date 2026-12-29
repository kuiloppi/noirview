//! What a window or a menu tells of a file (its prompt, its size): read on a
//! thread, so a slow disk, or a network drive that is gone, does not stop
//! NoirView.
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError};
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub struct Later<T> {
    path: PathBuf,
    asked: Instant,
    found: Option<T>,
    coming: Option<Receiver<T>>,
}
/// An answer that comes this soon is waited for: nothing flickers.
#[cfg(not(test))]
pub fn quick() -> Duration {
    Duration::from_millis(30)
}
#[cfg(test)]
thread_local! {
    /// (On a machine busy with other tests nothing comes in 30 ms.)
    pub static QUICK: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::from_secs(9)) };
}
#[cfg(test)]
pub fn quick() -> Duration {
    QUICK.get()
}
impl<T: Default + Send + 'static> Later<T> {
    #[cfg(test)]
    pub fn known(path: PathBuf, found: T) -> Self {
        Self {
            path,
            asked: Instant::now(),
            found: Some(found),
            coming: None,
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// What `read` tells of `path`, kept in `slot`; `None` until it is known
    /// (a frame is asked for then). Asked again when older than `fresh`: the
    /// old answer stays until the new one comes.
    pub fn of<'a>(
        slot: &'a mut Option<Self>,
        path: &Path,
        fresh: Option<Duration>,
        ctx: &egui::Context,
        read: impl FnOnce(&Path) -> T + Send + 'static,
    ) -> Option<&'a T> {
        slot.take_if(|s| s.path != path);
        let old = |s: &Self| s.coming.is_none() && fresh.is_some_and(|f| s.asked.elapsed() > f);
        let wait = if slot.is_none() {
            quick()
        } else {
            Duration::ZERO
        };
        if slot.as_ref().is_none_or(old) {
            let (tx, rx) = bounded(1);
            let (file, ctx) = (path.to_path_buf(), ctx.clone());
            // (Not started: the channel is closed, and nothing is known.)
            let _ = std::thread::Builder::new().spawn(move || {
                let _ = tx.send(read(&file));
                ctx.request_repaint();
            });
            *slot = Some(Self {
                path: path.to_path_buf(),
                asked: Instant::now(),
                found: slot.take().and_then(|s| s.found),
                coming: Some(rx),
            });
        }
        let here = slot.as_mut()?;
        if let Some(coming) = &here.coming {
            match coming.recv_timeout(wait) {
                Ok(found) => (here.found, here.coming) = (Some(found), None),
                Err(RecvTimeoutError::Disconnected) => {
                    here.found.get_or_insert_default();
                    here.coming = None;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        here.found.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_file_is_told_of_later_and_a_quick_one_at_once() {
        QUICK.set(Duration::from_millis(30));
        let ctx = egui::Context::default();
        let (a, b) = (Path::new("a"), Path::new("b"));
        let mut slot = None;
        while Later::of(&mut slot, a, None, &ctx, |_| 1) != Some(&1) {}
        // Known: not read again.
        assert_eq!(Later::of(&mut slot, a, None, &ctx, |_| 2), Some(&1));
        // Another file, on a disk that does not answer yet.
        let (go, wait) = bounded::<()>(1);
        let start = Instant::now();
        let slow = move |_: &Path| {
            let _ = wait.recv();
            3
        };
        assert_eq!(Later::of(&mut slot, b, None, &ctx, slow), None);
        assert_eq!(Later::of(&mut slot, b, None, &ctx, |_| 4), None);
        assert!(start.elapsed() < Duration::from_secs(5));
        go.send(()).unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        while Later::of(&mut slot, b, None, &ctx, |_| 4).is_none() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(Later::of(&mut slot, b, None, &ctx, |_| 4), Some(&3));
        // Asked again when old; the old answer stays until then.
        let fresh = Some(Duration::ZERO);
        std::thread::sleep(Duration::from_millis(2));
        while Later::of(&mut slot, b, fresh, &ctx, |_| 5) != Some(&5) {
            assert!(slot.as_ref().is_some_and(|s| s.found.is_some()));
            assert!(Instant::now() < end);
        }
        // Its reading ended in a panic: nothing is known.
        let broken = |_: &Path| -> i32 { std::panic::resume_unwind(Box::new(())) };
        let mut slot = None;
        while Later::of(&mut slot, a, None, &ctx, broken).is_none() {
            assert!(Instant::now() < end);
        }
        assert_eq!(slot.unwrap().found, Some(0));
    }
}
