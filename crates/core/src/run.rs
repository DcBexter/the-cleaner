//! The only place that starts programs. An absolute path, every argument on its own, no shell, a time limit, limited
//! output, no window on Windows, and cancelling through a flag. Cancelling ends the whole tree: the process group on
//! Linux, on Windows a job object that ends everything when its handle is closed.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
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
    fn adopt(child: &std::process::Child, _bound: bool) -> std::io::Result<Self> {
        // process_group(0) made the process the leader of its group, so its ID is the group.
        Ok(Self(child.id()))
    }

    fn is_empty(&self) -> bool {
        // SAFETY: signal 0 is never sent, the call only says whether the group still has a process.
        unsafe { libc::killpg(self.0 as libc::pid_t, 0) != 0 }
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
    /// Takes in a child that was created asleep and wakes it, so it cannot start anything that we would not see.
    /// `bound`: the tree ends with us.
    fn adopt(child: &std::process::Child, bound: bool) -> std::io::Result<Self> {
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
        if bound {
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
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
        wake(child.id())?;
        Ok(tree)
    }

    fn is_empty(&self) -> bool {
        use windows::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation, QueryInformationJobObject,
        };
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: `info` is valid memory of the size that is passed, the handle is ours while `self` lives.
        let asked = unsafe {
            QueryInformationJobObject(
                Some(self.0),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                None,
            )
        };
        asked.is_err() || info.ActiveProcesses == 0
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

/// Lets a process run that was created asleep. It has only this one thread, and `std` does not hand out its handle.
#[cfg(windows)]
fn wake(process: u32) -> std::io::Result<()> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    let io = |e: windows::core::Error| std::io::Error::other(e.message());
    // SAFETY: no pointers are passed. The handle is ours and closed below.
    let threads = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }.map_err(io)?;
    let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    let mut woken = false;
    // SAFETY: `entry` is valid memory and `dwSize` holds its size, as the call demands.
    let mut more = unsafe { Thread32First(threads, &mut entry) };
    while more.is_ok() && !woken {
        if entry.th32OwnerProcessID == process {
            // SAFETY: the thread belongs to our child, which cannot end while it sleeps.
            if let Ok(thread) = unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) } {
                // SAFETY: the handle was just opened with this right and is closed only here.
                woken = unsafe { ResumeThread(thread) } != u32::MAX;
                let _ = unsafe { CloseHandle(thread) };
            }
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(threads, &mut entry) };
    }
    // SAFETY: the handle comes from the call above and is closed only here.
    let _ = unsafe { CloseHandle(threads) };
    if woken { Ok(()) } else { Err(std::io::Error::other("the program could not be woken")) }
}

/// Starts the program as the root of a tree. `bound`: without a window, and it ends with us.
fn start(program: &Path, args: &[&str], bound: bool) -> Result<(Child, Tree), RunError> {
    if !program.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stderr(Stdio::null());
    command.stdout(if bound { Stdio::piped() } else { Stdio::null() });
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_SUSPENDED, see `Tree::adopt`. CREATE_NO_WINDOW: a console window would flash up.
        command.creation_flags(if bound { 0x0800_0004 } else { 0x4 });
    }
    let mut child = command.spawn().map_err(RunError::Spawn)?;
    match Tree::adopt(&child, bound) {
        Ok(tree) => Ok((child, tree)),
        Err(e) => {
            // Without the tree we do not go on, a grandchild would be left alone.
            let _ = child.kill();
            let _ = child.wait();
            Err(RunError::Spawn(e))
        }
    }
}

/// For programs with a window of their own, such as uninstallers: no time limit, and nothing is ever killed, half an
/// uninstall is worse than none. Waits for the whole tree, because many go on in a copy of themselves and the first
/// process ends at once. `stop` only ends the waiting. The code is the one of the first process.
// ponytail: A browser that the uninstaller opens for a farewell page belongs to the tree as well. Then the user has to
// close it or cancel. Leaving out browsers by name is the way out if that turns up often.
pub fn run_and_wait(program: &Path, args: &[&str], stop: &AtomicBool) -> Result<Output, RunError> {
    let (mut child, tree) = start(program, args, false)?;
    let mut code = None;
    loop {
        if code.is_none() {
            code = child.try_wait().map_err(RunError::Spawn)?.map(|status| status.code().unwrap_or(-1));
        }
        if code.is_some() && tree.is_empty() {
            return Ok(Output { code, ..Output::default() });
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(Output { stopped: true, ..Output::default() });
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Starts `program` with `args`. When the time is up or `stop` is set, the whole tree ends.
pub fn run(program: &Path, args: &[&str], limits: Limits, stop: &AtomicBool) -> Result<Output, RunError> {
    let (mut child, tree) = start(program, args, true)?;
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

    /// Like an uninstaller that goes on in a copy of itself: the first process ends at once, the second one works on.
    #[test]
    fn waiting_ends_with_the_last_process_of_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("mark");
        let system = std::env::var("SystemRoot").unwrap_or_default();
        let (program, args) = if cfg!(windows) {
            let ping = format!(r"start /b cmd /c ping -n 3 127.0.0.1 ^>nul ^& echo x^>{}", mark.display());
            (Path::new(&system).join("System32").join("cmd.exe"), ["/C".to_owned(), ping])
        } else {
            ("/bin/sh".into(), ["-c".to_owned(), format!("(sleep 2; echo x > '{}') & exit 0", mark.display())])
        };
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run_and_wait(&program, &args, &AtomicBool::new(false)).unwrap();
        assert_eq!(out.code, Some(0));
        assert!(mark.exists(), "did not wait for the second process");
        assert!(run_and_wait(&program, &args, &AtomicBool::new(true)).unwrap().stopped);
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
