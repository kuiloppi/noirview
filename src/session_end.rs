//! Windows ends the programs that are open as the computer shuts down or
//! restarts, or the user signs out, without the close button's question: it
//! tells their windows and ends them when those have answered. The window
//! library leaves that unanswered, so a hidden window of NoirView's own hears
//! it and keeps Windows waiting while the last changes are saved.
#[cfg(windows)]
use std::time::Duration;

/// How long Windows waits: over five seconds it tells the user that the program
/// is in the way.
#[cfg(windows)]
const WAIT: Duration = Duration::from_millis(4500);

/// `ends` runs (on a thread of its own) as Windows is about to end NoirView.
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn listen(ends: impl Fn() + Send + 'static) {
    #[cfg(windows)]
    let _ = std::thread::Builder::new()
        .name("session end".into())
        .spawn(move || imp::hear(Box::new(ends), WAIT, |_| {}));
}

#[cfg(windows)]
mod imp {
    use std::{cell::RefCell, time::Duration};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW, MSG,
        WM_ENDSESSION, WNDCLASSW, WS_OVERLAPPED,
    };

    type Ends = Box<dyn Fn()>;
    thread_local! {
        static ENDS: RefCell<Option<(Ends, Duration)>> = const { RefCell::new(None) };
    }

    /// Makes the hidden window (told to `made`) and answers for it.
    pub fn hear(ends: Ends, wait: Duration, made: impl Fn(HWND)) {
        ENDS.set(Some((ends, wait)));
        let name = windows_sys::core::w!("NoirViewSessionEnd");
        unsafe {
            let mut class: WNDCLASSW = std::mem::zeroed();
            class.lpfnWndProc = Some(answer);
            class.lpszClassName = name;
            RegisterClassW(&class);
            // Never shown. (A window only for messages would not be told.)
            let null = std::ptr::null_mut();
            let window = CreateWindowExW(
                0,
                name,
                name,
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                null,
                null,
                null,
                std::ptr::null(),
            );
            if window.is_null() {
                return;
            }
            made(window);
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null, 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        }
    }
    unsafe extern "system" fn answer(w: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        // (0: another program kept the session from ending.)
        if message == WM_ENDSESSION && wp != 0 {
            ENDS.with_borrow(|e| {
                if let Some((ends, wait)) = e {
                    ends();
                    // NoirView ends by itself once all is saved.
                    std::thread::sleep(*wait);
                }
            });
            return 0;
        }
        unsafe { DefWindowProcW(w, message, wp, lp) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::mpsc::channel;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindow, SendMessageW, GW_OWNER, WM_QUERYENDSESSION,
        };

        #[test]
        fn the_end_of_the_session_is_heard_and_waits() {
            let (made, window) = channel();
            let (end, ended) = channel();
            std::thread::spawn(move || {
                let ends = move || end.send(()).unwrap();
                hear(Box::new(ends), Duration::from_millis(300), move |w| {
                    made.send(w as usize).unwrap()
                });
            });
            let window = window.recv_timeout(Duration::from_secs(20)).unwrap() as HWND;
            unsafe {
                assert!(GetWindow(window, GW_OWNER).is_null());
                assert_eq!(SendMessageW(window, WM_QUERYENDSESSION, 0, 0), 1);
                SendMessageW(window, WM_ENDSESSION, 0, 0);
                assert!(ended.try_recv().is_err(), "the session goes on");
                let from = std::time::Instant::now();
                SendMessageW(window, WM_ENDSESSION, 1, 0);
                assert!(ended.try_recv().is_ok());
                assert!(
                    from.elapsed() >= Duration::from_millis(290),
                    "Windows waits"
                );
            }
        }
    }
}
