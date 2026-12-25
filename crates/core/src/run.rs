//! The only place that starts programs. An absolute path, every argument on its own, no shell, a time limit, limited
//! output, no window on Windows, and cancelling through a flag. Cancelling ends the whole tree: the process group on
//! Linux, on Windows a job object that ends everything when its handle is closed.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub timeout: Duration,
    /// This many bytes of output are kept, the rest is read and dropped
    pub max_output: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// Exit code, `None` when the time limit or the flag ended it
    pub code: Option<i32>,
    pub stdout: String,
    pub timed_out: bool,
    pub stopped: bool,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

#[derive(Debug)]
pub enum RunError {
    /// Only absolute paths, so nobody can slip in another program through the search path
    NotAbsolute,
    Spawn(std::io::Error),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAbsolute => write!(f, "only an absolute path may be started"),
            Self::Spawn(e) => write!(f, "the program could not be started: {e}"),
        }
    }
}

/// The process tree of a run: group on Linux, job object on Windows. It covers grandchildren too.
#[cfg(unix)]
struct Tree(u32);

#[cfg(unix)]
impl Tree {
    fn adopt(child: &std::process::Child) -> std::io::Result<Self> {
        // process_group(0) made the process the leader of its group, so its ID is the group.
        Ok(Self(child.id()))
    }

    fn kill(&self) {
        // SAFETY: killpg only sends a signal to the group with this ID. If it is empty we ignore the error.
        // ponytail: the ID can be used again once the group has ended. The window is small, right before the end.
        unsafe {
            libc::killpg(self.0 as libc::pid_t, libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
struct Tree(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Tree {
    fn adopt(child: &std::process::Child) -> std::io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        let io = |e: windows::core::Error| std::io::Error::other(e.message());
        // SAFETY: no name and no security attributes. The handle is ours afterwards, Drop closes it.
        let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }.map_err(io)?;
        let tree = Self(job);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` lives during the call and has the size we pass.
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(io)?;
        // SAFETY: the handle of the child lives as long as the child, which the caller holds.
        unsafe { AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())) }.map_err(io)?;
        Ok(tree)
    }

    fn kill(&self) {
        use windows::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: the handle is ours while `self` lives. Errors are ignored: the child may have ended already.
        let _ = unsafe { TerminateJobObject(self.0, 1) };
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        // SAFETY: the handle is closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Starts `program` with `args`. When the time is up or `stop` is set, the whole tree ends.
pub fn run(program: &Path, args: &[&str], limits: Limits, stop: &AtomicBool) -> Result<Output, RunError> {
    if !program.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a console window would flash up
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(RunError::Spawn)?;
    let tree = match Tree::adopt(&child) {
        Ok(tree) => tree,
        Err(e) => {
            // Without the tree we do not go on, a grandchild would be left alone.
            let _ = child.kill();
            let _ = child.wait();
            return Err(RunError::Spawn(e));
        }
    };
    let pipe = child.stdout.take();
    let max = limits.max_output;
    // The output is always read, a full pipe would block. That happens in a thread of its own.
    let (out_tx, out_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut pipe) = pipe {
            let mut buf = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let room = max.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
            }
        }
        let _ = out_tx.send(kept);
    });
    // A guard waits for the child, so its end arrives at once.
    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        let code = child.wait().ok().and_then(|status| status.code());
        let _ = done_tx.send(code);
    });

    let deadline = Instant::now() + limits.timeout;
    let (mut timed_out, mut stopped) = (false, false);
    let code = loop {
        // The flag is read every 20 ms, the end of the child wakes us at once.
        match done_rx.recv_timeout(Duration::from_millis(20)) {
            Ok(code) => break code,
            Err(RecvTimeoutError::Disconnected) => break None,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if stop.load(Ordering::Relaxed) {
            stopped = true;
        } else if Instant::now() >= deadline {
            timed_out = true;
        }
        if stopped || timed_out {
            tree.kill();
            let _ = done_rx.recv();
            break None;
        }
    };
    // The output comes when everyone writing to the pipe is gone. A grandchild holding it open must not keep us waiting.
    let kept = out_rx.recv_timeout(Duration::from_millis(500)).unwrap_or_default();
    Ok(Output { code, stdout: String::from_utf8_lossy(&kept).into_owned(), timed_out, stopped })
}

/// Starts our own helper through `by`, that is pkexec or sudo, which ask for the password. We talk through its input
/// and output, see `elevate`.
#[cfg(unix)]
pub(crate) fn helper(by: &Path, args: &[&std::ffi::OsStr], errors: bool) -> Result<std::process::Child, RunError> {
    if !by.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    // In the same process group as we are: only then may sudo read the password from the terminal.
    let mut command = Command::new(by);
    command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped());
    command.stderr(if errors { Stdio::inherit() } else { Stdio::null() });
    command.spawn().map_err(RunError::Spawn)
}

/// Starts our own helper without a window. With the verb `runas` Windows asks the user first and gives it administrator
/// rights; a no is the error 1223. `args` goes to the helper as it is, so it must not need any quotes.
#[cfg(windows)]
pub(crate) fn helper(program: &Path, args: &str, verb: &str) -> Result<std::os::windows::io::OwnedHandle, RunError> {
    if !program.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    // A thread of its own, because the call wants COM in the way of windows, which may not fit the caller.
    thread::scope(|scope| scope.spawn(|| shell_start(program, args, verb)).join())
        .unwrap_or_else(|_| Err(std::io::Error::other("the start crashed")))
        .map_err(RunError::Spawn)
}

#[cfg(windows)]
fn shell_start(program: &Path, args: &str, verb: &str) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SW_HIDE};
    use windows::core::{HSTRING, PCWSTR};
    // The question comes to the front only when it belongs to the window in front, so name ours.
    let mut owner = 0;
    // SAFETY: no pointers but `owner`, which is valid memory for the result.
    let mut window = unsafe { GetForegroundWindow() };
    // SAFETY: as above. A window that is gone meanwhile leaves `owner` at 0.
    unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
    if owner != std::process::id() {
        window = Default::default();
    }
    let folder = HSTRING::from(program.parent().unwrap_or(program));
    let (file, args, verb) = (HSTRING::from(program), HSTRING::from(args), HSTRING::from(verb));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: window,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: this thread is ours and has not set up COM yet. Every success is matched by CoUninitialize below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    // SAFETY: `info` has its size and its texts live until the call returns.
    let started = unsafe { ShellExecuteExW(&mut info) }.map_err(|_| std::io::Error::last_os_error());
    if com.is_ok() {
        // SAFETY: see above.
        unsafe { CoUninitialize() };
    }
    started?;
    if info.hProcess.is_invalid() {
        return Err(std::io::Error::other("Windows did not say which process it started"));
    }
    // SAFETY: SEE_MASK_NOCLOSEPROCESS gives us this handle, and nobody else closes it.
    Ok(unsafe { OwnedHandle::from_raw_handle(info.hProcess.0) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(ms: u64) -> Limits {
        Limits { timeout: Duration::from_millis(ms), max_output: 16 }
    }

    #[test]
    fn a_relative_program_is_refused() {
        let stop = AtomicBool::new(false);
        assert!(matches!(run(Path::new("sleep"), &[], limits(1000), &stop), Err(RunError::NotAbsolute)));
    }

    #[cfg(unix)]
    #[test]
    fn output_is_cut_and_the_exit_code_is_kept() {
        let stop = AtomicBool::new(false);
        let out =
            run(Path::new("/bin/echo"), &["0123456789012345678901234567890123456789"], limits(5000), &stop).unwrap();
        assert!(out.success());
        assert_eq!(out.stdout.len(), 16);
    }

    #[cfg(unix)]
    #[test]
    fn a_slow_program_is_stopped_at_the_time_limit() {
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let out = run(Path::new("/bin/sleep"), &["30"], limits(200), &stop).unwrap();
        assert!(out.timed_out && out.code.is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn a_flag_stops_a_running_program() {
        let stop = AtomicBool::new(true);
        let out = run(Path::new("/bin/sleep"), &["30"], limits(60_000), &stop).unwrap();
        assert!(out.stopped && !out.timed_out);
    }

    /// A grandchild that writes a file after the end. When the tree is gone, the file never appears.
    #[cfg(unix)]
    #[test]
    fn a_grandchild_is_stopped_with_its_parent() {
        let stop = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("mark");
        let script = format!("(sleep 1; touch '{}') & sleep 30", mark.display());
        let out = run(Path::new("/bin/sh"), &["-c", &script], limits(300), &stop).unwrap();
        assert!(out.timed_out);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!mark.exists(), "the grandchild lived on");
    }

    /// The same on Windows: cmd starts PowerShell, which must not write anything after the end.
    #[cfg(windows)]
    #[test]
    fn a_grandchild_is_stopped_with_its_parent() {
        let stop = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("mark");
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let cmd = Path::new(&system).join("System32").join("cmd.exe");
        let line = format!(
            "powershell -NoProfile -Command Start-Sleep -Seconds 2; New-Item -ItemType File -Path '{}'",
            mark.display()
        );
        let out = run(&cmd, &["/C", &line], limits(300), &stop).unwrap();
        assert!(out.timed_out);
        std::thread::sleep(Duration::from_millis(5000));
        assert!(!mark.exists(), "the grandchild lived on");
    }
}
