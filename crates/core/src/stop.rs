//! Somebody wants this program to end: Ctrl+C, `kill`, a closed terminal, a lost SSH connection. Whoever changes
//! something finishes the step first and writes down what is done. Otherwise it would be gone and in no log.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

static ASKED: AtomicBool = AtomicBool::new(false);
/// It was only Ctrl+C.
static KEY: AtomicBool = AtomicBool::new(false);
/// The terminal is gone.
static GONE: AtomicBool = AtomicBool::new(false);
/// A view is open and nothing is being changed, so without a terminal there is nothing left to do.
static IDLE: AtomicBool = AtomicBool::new(false);

/// From [`listen`]. While it lives, the program does not end by itself but has to look at [`asked`]. Pressing Ctrl+C
/// once more still ends it at once.
pub struct Listening {
    before: system::Before,
}

/// For a command, while it changes something. `nohup` keeps its meaning.
pub fn listen() -> Listening {
    Listening { before: system::listen(false) }
}

/// For a view, as long as it is open. Nobody looks at it without a terminal, so it does not outlive it.
pub fn listen_in_view() -> Listening {
    let listening = Listening { before: system::listen(true) };
    working(false);
    listening
}

impl Drop for Listening {
    fn drop(&mut self) {
        IDLE.store(false, SeqCst);
        system::leave(&self.before);
    }
}

/// The view says whether it is changing something right now. If not, the end of the terminal ends it at once. It could
/// not do that itself: crossterm keeps on reading from a terminal that is gone, with a whole processor, and never
/// comes back.
pub fn working(yes: bool) {
    IDLE.store(!yes, SeqCst);
}

/// After the step: the view cannot go on without a terminal, for the same reason.
pub fn end_without_terminal() {
    if GONE.load(SeqCst) {
        std::process::exit(129);
    }
}

pub fn asked() -> bool {
    ASKED.load(SeqCst)
}

/// Ctrl+C at the question for a password only means no, so the view goes on. Anything else still counts.
pub fn forget_key() {
    if KEY.swap(false, SeqCst) {
        ASKED.store(false, SeqCst);
    }
}

#[cfg(unix)]
mod system {
    use super::{ASKED, GONE, IDLE, KEY, SeqCst};

    const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
    pub(super) type Before = [libc::sighandler_t; 3];

    /// Only what a signal handler may do: atomics, `_exit` and `raise`.
    extern "C" fn heard(signal: libc::c_int) {
        if signal == libc::SIGHUP {
            GONE.store(true, SeqCst);
            if IDLE.load(SeqCst) {
                // SAFETY: ends the process, allowed in a handler.
                unsafe { libc::_exit(129) };
            }
        }
        let again = ASKED.swap(true, SeqCst);
        if signal == libc::SIGINT {
            if again {
                // SAFETY: ends the process, allowed in a handler.
                unsafe { libc::_exit(130) };
            }
            KEY.store(true, SeqCst);
        } else {
            KEY.store(false, SeqCst);
        }
        // The view sleeps until something comes from the terminal. A new size does, whoever sends it, and nobody else
        // cares about it.
        // SAFETY: allowed in a handler, and by itself this signal does nothing.
        unsafe { libc::raise(libc::SIGWINCH) };
    }

    pub(super) fn listen(view: bool) -> Before {
        SIGNALS.map(|signal| {
            // SAFETY: `heard` has the form the call wants and lives as long as the program.
            let before = unsafe { libc::signal(signal, heard as *const () as libc::sighandler_t) };
            if before == libc::SIG_IGN && !view {
                // SAFETY: as above, with a constant.
                unsafe { libc::signal(signal, libc::SIG_IGN) };
            }
            before
        })
    }

    pub(super) fn leave(before: &Before) {
        for (signal, before) in SIGNALS.into_iter().zip(before) {
            // SAFETY: puts back what the system gave us.
            unsafe { libc::signal(signal, *before) };
        }
    }
}

#[cfg(windows)]
mod system {
    use super::{ASKED, GONE, IDLE, KEY, SeqCst};
    use std::time::Duration;
    use windows::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
    use windows::core::BOOL;

    /// Windows keeps a list of everybody who listens.
    pub(super) struct Before;

    /// Windows calls this in a thread of its own.
    unsafe extern "system" fn heard(event: u32) -> BOOL {
        let key = event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT;
        let again = ASKED.swap(true, SeqCst);
        KEY.store(key, SeqCst);
        if key {
            // "Not handled" lets Windows end the program.
            return (!again).into();
        }
        // The window of the terminal was closed. Windows ends the program when this returns, or after some seconds.
        GONE.store(true, SeqCst);
        if !IDLE.load(SeqCst) {
            std::thread::sleep(Duration::from_secs(60));
        }
        true.into()
    }

    pub(super) fn listen(_view: bool) -> Before {
        // SAFETY: `heard` has the form the call wants and lives as long as the program. Without a console there is
        // nothing to hear.
        let _ = unsafe { SetConsoleCtrlHandler(Some(heard), true) };
        Before
    }

    pub(super) fn leave(_: &Before) {
        // SAFETY: as above.
        let _ = unsafe { SetConsoleCtrlHandler(Some(heard), false) };
    }

    #[cfg(test)]
    pub(super) fn press_ctrl_c() -> bool {
        // SAFETY: only sets two flags for this event.
        unsafe { heard(CTRL_C_EVENT) }.as_bool()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, the flags are there only once.
    #[test]
    fn a_signal_is_heard_and_ctrl_c_can_be_forgotten() {
        let listening = listen();
        assert!(!asked());
        #[cfg(unix)]
        // SAFETY: only `heard` above gets them.
        unsafe {
            libc::raise(libc::SIGINT);
        }
        #[cfg(windows)]
        assert!(system::press_ctrl_c() && !system::press_ctrl_c(), "the second time Windows may end us");
        assert!(asked());
        forget_key();
        assert!(!asked());
        #[cfg(unix)]
        {
            // SAFETY: as above.
            unsafe { libc::raise(libc::SIGTERM) };
            forget_key();
            assert!(asked(), "somebody really wants the end");
            ASKED.store(false, SeqCst);
        }
        drop(listening);
    }
}
