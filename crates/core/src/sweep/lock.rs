//! Is a program using this profile right now? Browsers hold a file for as long as they run. That answers it for every
//! browser, also where nobody has written down what its process is called.

use std::path::Path;

/// `lockfile` and `parent.lock`: the browser opens them without letting anybody else write.
/// <https://github.com/chromium/chromium/blob/main/chrome/browser/process_singleton_win.cc>,
/// <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/profile/nsProfileLock.cpp>
#[cfg(windows)]
pub(crate) fn held(lock: &Path) -> bool {
    use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
    let refused = [ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION].map(|code| Some(code.0 as i32));
    let opened = std::fs::File::options().write(true).open(lock);
    opened.is_err_and(|error| refused.contains(&error.raw_os_error()))
}

/// `SingletonLock` is a link that points to "computer-process". `.parentlock` is a file with a lock on it, which ends
/// together with the process.
/// <https://github.com/chromium/chromium/blob/main/chrome/browser/process_singleton_posix.cc>,
/// <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/profile/nsProfileLock.cpp>
// ponytail: after a crash another process may have got the old number. Then the browser counts as running until it was
// started and closed once, nothing is lost by that.
#[cfg(unix)]
pub(crate) fn held(lock: &Path) -> bool {
    use std::os::fd::AsRawFd;
    if let Ok(target) = std::fs::read_link(lock) {
        let target = target.to_string_lossy().into_owned();
        let process = target.rsplit('-').next().filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
        return process.is_some_and(|id| Path::new("/proc").join(id).exists());
    }
    let Ok(file) = std::fs::File::open(lock) else { return false };
    // SAFETY: `flock` is plain numbers, all zero is a valid one: the whole file.
    let mut asked: libc::flock = unsafe { std::mem::zeroed() };
    asked.l_type = libc::F_WRLCK as libc::c_short;
    asked.l_whence = libc::SEEK_SET as libc::c_short;
    // SAFETY: the file is open, `asked` is valid memory for question and answer. This only asks, it locks nothing.
    let answer = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &raw mut asked) };
    answer == 0 && asked.l_type != libc::F_UNLCK as libc::c_short
}

/// Holds a file as a running Chromium does: others may read it, not write. Until the result is dropped.
#[cfg(all(windows, test))]
pub(crate) fn hold(lock: &Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::File::options().write(true).share_mode(1).open(lock).expect("test file")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_counts_only_while_somebody_holds_it() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("lockfile");
        assert!(!held(&lock), "nobody was ever here");
        std::fs::write(&lock, "").unwrap();
        assert!(!held(&lock), "Firefox leaves its file behind");
        #[cfg(windows)]
        {
            let browser = hold(&lock);
            assert!(held(&lock));
            drop(browser);
            assert!(!held(&lock));
        }
        #[cfg(unix)]
        {
            let link = dir.path().join("SingletonLock");
            std::os::unix::fs::symlink(format!("my-computer-{}", std::process::id()), &link).unwrap();
            assert!(held(&link));
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink("my-computer-4294967295", &link).unwrap();
            assert!(!held(&link), "left behind by a crash");
            // A lock of this very process does not count for itself, so another one has to hold it.
            let hold = "import fcntl,sys;f=open(sys.argv[1],'r+');fcntl.lockf(f,fcntl.LOCK_EX);print(1,flush=True);sys.stdin.read()";
            let browser = std::process::Command::new("python3")
                .args(["-I", "-c", hold])
                .arg(&lock)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn();
            // Not every computer has Python, the runners of the CI do.
            if let Ok(mut browser) = browser {
                let mut ready = [0];
                std::io::Read::read_exact(browser.stdout.as_mut().unwrap(), &mut ready).unwrap();
                assert!(held(&lock));
                drop(browser.stdin.take());
                browser.wait().unwrap();
                assert!(!held(&lock));
            }
        }
    }
}
