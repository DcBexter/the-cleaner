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
    run_into(program, args, limits, stop, false)
}

/// Like [`run`], but the output is what the program writes as errors. For tools that answer that way.
pub fn run_for_errors(program: &Path, args: &[&str], limits: Limits, stop: &AtomicBool) -> Result<Output, RunError> {
    run_into(program, args, limits, stop, true)
}

fn run_into(
    program: &Path,
    args: &[&str],
    limits: Limits,
    stop: &AtomicBool,
    errors: bool,
) -> Result<Output, RunError> {
    if !program.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    let mut command = Command::new(program);
    let (out, err) = if errors { (Stdio::null(), Stdio::piped()) } else { (Stdio::piped(), Stdio::null()) };
    command.args(args).stdin(Stdio::null()).stdout(out).stderr(err);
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
    let pipe: Option<Box<dyn Read + Send>> = match (child.stdout.take(), child.stderr.take()) {
        (Some(out), _) => Some(Box::new(out)),
        (_, Some(err)) => Some(Box::new(err)),
        _ => None,
    };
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

/// Starts an uninstaller as the Windows settings do, with its command line word for word and its own window. Windows
/// itself asks for administrator rights when the program wants them, and shows who made it. No time limit, and nothing
/// is ever killed: half an uninstall is worse than none.
///
/// Many go on in a copy of themselves and the first process ends at once, so this waits for all processes that came
/// from it. `gone` says that the program is no longer in the list. If something still runs then, such as a launcher or
/// a browser with a farewell page, it does not hold us up for long. `stop` only ends the waiting.
#[cfg(windows)]
pub fn uninstall(
    program: &Path,
    rest: &str,
    gone: &(dyn Fn() -> bool + Sync),
    stop: &AtomicBool,
) -> Result<(), RunError> {
    /// After the entry is gone the rest of the files follows.
    const AFTERWARDS: Duration = Duration::from_secs(10);
    /// Time to confirm it in the window of a launcher.
    const LAUNCHER: Duration = Duration::from_secs(120);
    if !program.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    // Addresses such as steam://uninstall/1 go to a launcher that stays open, so its end says nothing.
    let launcher = rest.contains("://").then(|| Instant::now() + LAUNCHER);
    let strangers = processes().into_iter().map(|(id, _)| id).collect();
    // A thread of its own, because the call wants COM in the way of windows, which may not fit the caller.
    let first = thread::scope(|scope| scope.spawn(|| start_like_explorer(program, rest)).join());
    let first = first.unwrap_or_else(|_| Err(std::io::Error::other("the start crashed"))).map_err(RunError::Spawn)?;
    let mut family = Family { strangers, members: first.into_iter().collect() };
    let mut gone_since = None;
    while !stop.load(Ordering::Relaxed) && family.is_alive() && launcher.is_none_or(|end| Instant::now() < end) {
        if gone() && gone_since.get_or_insert_with(Instant::now).elapsed() > AFTERWARDS {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    // The entry may go a moment after the last process, when a service does the work.
    let end = Instant::now() + Duration::from_secs(2);
    while !gone() && !stop.load(Ordering::Relaxed) && Instant::now() < end {
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// The process ID, `None` when Windows does not tell one because it was handed to a running program.
#[cfg(windows)]
fn start_like_explorer(program: &Path, rest: &str) -> std::io::Result<Option<u32>> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::System::Threading::GetProcessId;
    use windows::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
    use windows::core::{HSTRING, PCWSTR};
    let file = HSTRING::from(program);
    // Not its own folder: nobody could delete that while a process stands in it.
    let folder = HSTRING::from(std::env::var_os("SystemRoot").unwrap_or_default());
    let rest = HSTRING::from(rest);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(rest.as_ptr()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        // Tests start console programs and shall not leave windows behind.
        nShow: if cfg!(test) { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
        ..Default::default()
    };
    // SAFETY: this thread is ours and has not set up COM yet. Every success is matched by CoUninitialize below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    // SAFETY: `info` has its size and its texts live until the call returns.
    let started = unsafe { ShellExecuteExW(&mut info) }.map_err(|_| std::io::Error::last_os_error());
    let mut process = None;
    if started.is_ok() && !info.hProcess.is_invalid() {
        // SAFETY: the handle was just given to us and is closed only here.
        unsafe {
            process = Some(GetProcessId(info.hProcess));
            let _ = CloseHandle(info.hProcess);
        }
    }
    if com.is_ok() {
        // SAFETY: see above.
        unsafe { CoUninitialize() };
    }
    started.map(|()| process)
}

/// The processes that came from one. This also sees those with more rights than ours, which a job object would not take
/// in. Windows gives the numbers of ended processes to new ones, and a process keeps the number of its parent even when
/// that number means another one by now. So whoever ran before the start is no child, and whoever has ended is out.
#[cfg(windows)]
struct Family {
    strangers: std::collections::HashSet<u32>,
    members: std::collections::HashSet<u32>,
}

#[cfg(windows)]
impl Family {
    /// Takes in new children and lets go of who has ended. Is anybody left?
    fn is_alive(&mut self) -> bool {
        self.update(&processes())
    }

    /// `all` are the numbers of all processes and of their parents.
    fn update(&mut self, all: &[(u32, u32)]) -> bool {
        loop {
            let is_new = |id: &u32| !self.members.contains(id) && !self.strangers.contains(id);
            let children = all.iter().filter(|(id, parent)| self.members.contains(parent) && is_new(id));
            let children: Vec<u32> = children.map(|(id, _)| *id).collect();
            if children.is_empty() {
                break;
            }
            self.members.extend(children);
        }
        let there: std::collections::HashSet<u32> = all.iter().map(|(id, _)| *id).collect();
        self.members.retain(|id| there.contains(id));
        self.strangers.retain(|id| there.contains(id));
        !self.members.is_empty()
    }
}

/// The numbers of all processes and of their parents. Without the hosts of console windows: they are children of the
/// program in them, but the window may stay open after its end.
#[cfg(windows)]
fn processes() -> Vec<(u32, u32)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    let mut all = Vec::new();
    // SAFETY: no pointers are passed. The handle is ours and closed once below.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return all };
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: `entry` is valid memory and `dwSize` holds its size, as the call demands.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) };
    while more.is_ok() {
        let end = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase();
        if !matches!(name.as_str(), "conhost.exe" | "openconsole.exe") {
            all.push((entry.th32ProcessID, entry.th32ParentProcessID));
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    // SAFETY: the handle comes from the call above and is closed only here.
    let _ = unsafe { CloseHandle(snapshot) };
    all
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
    fn errors_come_only_when_asked_for() {
        let stop = AtomicBool::new(false);
        let args = ["-c", "echo a; echo b >&2"];
        assert_eq!(run(Path::new("/bin/sh"), &args, limits(5000), &stop).unwrap().stdout, "a\n");
        assert_eq!(run_for_errors(Path::new("/bin/sh"), &args, limits(5000), &stop).unwrap().stdout, "b\n");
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

    #[cfg(windows)]
    #[test]
    fn numbers_used_again_do_not_make_strangers_family() {
        let mut family = Family { strangers: [7, 8].into(), members: [10].into() };
        // 8 is the child of an earlier process with the number 10. 11 and 12 are ours, 10 has ended already.
        assert!(family.update(&[(7, 1), (8, 10), (11, 10), (12, 11)]));
        assert_eq!(family.members, [11, 12].into());
        // A new process gets the number 10 and has a child: both are strangers.
        assert!(family.update(&[(10, 7), (13, 10), (12, 11)]));
        assert_eq!(family.members, [12].into());
        assert!(!family.update(&[(10, 7), (13, 10)]));
    }

    /// Like an uninstaller that goes on in a copy of itself: the first process ends at once, the second one works on.
    #[cfg(windows)]
    #[test]
    fn an_uninstaller_is_done_when_its_last_process_is() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("mark");
        let system = Path::new(&std::env::var("SystemRoot").unwrap()).join("System32");
        let rest = format!(r#"/C start /b cmd /c "ping -n 3 127.0.0.1 >nul & echo x>"{}"""#, mark.display());
        uninstall(&system.join("cmd.exe"), &rest, &|| mark.exists(), &AtomicBool::new(false)).unwrap();
        assert!(mark.exists(), "did not wait for the second process");
        let missing = uninstall(&system.join("surely-not-here.exe"), "", &|| true, &AtomicBool::new(false));
        assert!(matches!(missing, Err(RunError::Spawn(e)) if e.kind() == std::io::ErrorKind::NotFound));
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
