//! The only place that starts programs, always with an absolute path and never through a shell. Three ways:
//!
//! - [`run`] asks a question. It has a time limit and can be cancelled. That ends the whole tree: the process group on
//!   Linux, on Windows a job object that ends everything when its handle is closed.
//! - [`finish`] runs a command that changes something, such as a package manager. It is never ended, not even with us.
//! - [`run_and_wait`] runs an uninstaller with a window of its own. It is never ended either.

use crate::text::{Text, t};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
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
    /// From [`finish`] only the last lines, with what the program reported as errors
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

impl RunError {
    /// For people. The reason of the system comes in its own language.
    pub fn text(&self) -> Text {
        match self {
            Self::NotAbsolute => {
                t("Nur ein vollständiger Pfad darf gestartet werden", "Only an absolute path may be started")
            }
            Self::Spawn(e) => t(
                &format!("Das Programm ließ sich nicht starten: {e}"),
                &format!("The program could not be started: {e}"),
            ),
        }
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text().en)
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
        let sent = unsafe { libc::killpg(self.0 as libc::pid_t, 0) };
        // Any other error means there is one that we may not touch: it went on as root.
        sent != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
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
        // SAFETY: as above. The process sleeps since its creation, and the call only lets it go on.
        let woken = unsafe { NtResumeProcess(HANDLE(child.as_raw_handle())) };
        woken.ok().map_err(io)?;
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
        // When Windows does not say, somebody may still be there.
        asked.is_ok() && info.ActiveProcesses == 0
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

// Not in the crate `windows`. `std` keeps the handle of the first thread to itself, and looking for that one means a list
// of all threads of the computer, which takes longer than most programs we ask.
#[cfg(windows)]
#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtResumeProcess(process: windows::Win32::Foundation::HANDLE) -> windows::Win32::Foundation::NTSTATUS;
}

/// What a program is told besides its arguments: of our own variables those that begin with `without` are left out, then
/// the ones in `with` are added.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vars<'a> {
    pub without: &'a str,
    pub with: &'a [(&'a str, &'a str)],
}

/// Where the answer of a program comes from
#[derive(Clone, Copy, PartialEq, Eq)]
enum Heard {
    Output,
    Errors,
}

/// Starts the program as the root of a tree. `heard`: it answers a question, so it has no window and ends with us.
fn start(program: &Path, args: &[&str], vars: Vars, heard: Option<Heard>) -> Result<(Child, Tree), RunError> {
    if !program.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    let bound = heard.is_some();
    let mut command = Command::new(program);
    let out = |name: &std::ffi::OsString| {
        let (name, start) = (name.as_encoded_bytes(), vars.without.as_bytes());
        !start.is_empty() && name.len() >= start.len() && name[..start.len()].eq_ignore_ascii_case(start)
    };
    std::env::vars_os().map(|(name, _)| name).filter(out).for_each(|name| _ = command.env_remove(name));
    command.envs(vars.with.iter().copied());
    let pipe = |from| if heard == Some(from) { Stdio::piped() } else { Stdio::null() };
    command.stdin(Stdio::null()).stdout(pipe(Heard::Output)).stderr(pipe(Heard::Errors));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.args(args).process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_SUSPENDED, see `Tree::adopt`. CREATE_NO_WINDOW: a console window would flash up.
        command.creation_flags(if bound { 0x0800_0004 } else { 0x4 });
        if bound {
            command.args(args);
        } else {
            // Word for word: uninstallers read their line themselves, and NSIS does not understand its own folder in
            // quotes. And not in our folder or theirs: nobody could delete that while a process stands in it.
            args.iter().for_each(|arg| _ = command.raw_arg(arg));
            command.current_dir(program.ancestors().last().unwrap_or(program));
        }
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

/// Windows wants administrator rights for this program.
#[cfg(windows)]
const ELEVATION_REQUIRED: i32 = 740;
/// What was to go is gone, but something still runs: the rest of the files, or a browser with a farewell page.
const AFTERWARDS: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
/// A launcher such as Steam stays open, so its end says nothing. Time to confirm it in its window.
const LAUNCHER: Duration = Duration::from_secs(120);
/// So often we look whether an uninstaller is done.
const TICK: Duration = Duration::from_millis(100);
/// And so often at the list of all processes, as long as the job object knows of somebody. Then it is only about those
/// who got more rights, and that takes a question to the user. The list costs 10 ms of computing.
#[cfg(windows)]
const LOOK: Duration = Duration::from_millis(500);

/// The first process of an uninstaller, and how to ask who came from it.
struct Family {
    first: First,
    /// The exit code of the first process, `None` while it runs.
    code: Option<i32>,
    /// `None` for a program that Windows gave more rights than we have: no job object takes that in.
    tree: Option<Tree>,
    #[cfg(windows)]
    line: Descent,
}

enum First {
    Ours(Child),
    #[cfg(windows)]
    Elevated(std::os::windows::io::OwnedHandle),
}

impl Family {
    fn start(program: &Path, args: &[&str]) -> Result<Self, RunError> {
        #[cfg(windows)]
        let strangers = processes().into_iter().map(|(id, _)| id).collect();
        match start(program, args, Vars::default(), None) {
            Ok((child, tree)) => Ok(Self {
                #[cfg(windows)]
                line: Descent::new(strangers, child.id()),
                first: First::Ours(child),
                code: None,
                tree: Some(tree),
            }),
            // Windows itself asks, for exactly this program, and our own rights stay out of it.
            #[cfg(windows)]
            Err(RunError::Spawn(e)) if e.raw_os_error() == Some(ELEVATION_REQUIRED) => {
                Self::by_the_desktop(program, args, "runas").map_err(RunError::Spawn)
            }
            Err(e) => Err(e),
        }
    }

    #[cfg(windows)]
    fn by_the_desktop(program: &Path, args: &[&str], verb: &str) -> std::io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, System::Threading::GetProcessId};
        let strangers = processes().into_iter().map(|(id, _)| id).collect();
        let process = shell_start(program, &args.join(" "), verb, false)?;
        // SAFETY: the handle is ours while `process` lives.
        let id = unsafe { GetProcessId(HANDLE(process.as_raw_handle())) };
        Ok(Self { first: First::Elevated(process), code: None, tree: None, line: Descent::new(strangers, id) })
    }

    /// The exit code of the first process, `None` while it runs.
    fn ask(&mut self) -> std::io::Result<Option<i32>> {
        match &mut self.first {
            First::Ours(child) => Ok(child.try_wait()?.map(|status| status.code().unwrap_or(-1))),
            #[cfg(windows)]
            First::Elevated(process) => {
                use std::os::windows::io::AsRawHandle;
                use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
                use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
                let process = HANDLE(process.as_raw_handle());
                let mut code = 0;
                // SAFETY: the handle is ours while `self` lives, `code` is valid memory for the result.
                let ended = unsafe {
                    WaitForSingleObject(process, 0) == WAIT_OBJECT_0 && GetExitCodeProcess(process, &mut code).is_ok()
                };
                Ok(ended.then_some(code as i32))
            }
        }
    }

    /// Does the first process still run, or anybody who came from it? Has to be asked again and again from the start:
    /// one of them may start another and end, and without having seen it nobody knows whose child the other one is.
    fn goes_on(&mut self) -> std::io::Result<bool> {
        if self.code.is_none() {
            self.code = self.ask()?;
        }
        let goes_on = self.code.is_none() || self.tree.as_ref().is_some_and(|tree| !tree.is_empty());
        #[cfg(windows)]
        if goes_on && self.tree.is_some() && self.line.looked.elapsed() < LOOK {
            return Ok(true);
        }
        // One of them may have asked Windows for more rights, and then it is not in the job.
        // ponytail: with more rights than ours, one that starts another and ends between two looks is missed. Only an
        // administrator is told by Windows about every start.
        #[cfg(windows)]
        let goes_on = self.line.goes_on(&processes()) || goes_on;
        Ok(goes_on)
    }

    /// Waits for all of them, see [`run_and_wait`].
    fn wait(mut self, launcher: bool, gone: Option<&dyn Fn() -> bool>, stop: &AtomicBool) -> std::io::Result<Output> {
        let is_gone = || gone.is_some_and(|gone| gone());
        let launcher = launcher.then(|| Instant::now() + LAUNCHER);
        let mut gone_since = None;
        loop {
            let goes_on = self.goes_on()?;
            let gone = is_gone();
            if !goes_on && (launcher.is_none() || gone) {
                break;
            }
            if gone && gone_since.get_or_insert_with(Instant::now).elapsed() > AFTERWARDS {
                break;
            }
            if launcher.is_some_and(|end| Instant::now() > end) {
                break;
            }
            if stop.load(Ordering::Relaxed) {
                return Ok(Output { stopped: true, ..Output::default() });
            }
            thread::sleep(TICK);
        }
        // It may go a moment after the last process, when a service does the work.
        let end = Instant::now() + Duration::from_secs(2);
        while gone.is_some() && !is_gone() && !stop.load(Ordering::Relaxed) && Instant::now() < end {
            thread::sleep(TICK);
        }
        Ok(Output { code: self.code, ..Output::default() })
    }
}

/// Who came from whom, by the numbers of the processes. This also sees those with more rights than ours. Windows gives
/// the numbers of ended processes to new ones, and a process keeps the number of its parent even when that means
/// another one by now. So whoever ran before the start is no child, and whoever has ended is out.
#[cfg(windows)]
struct Descent {
    strangers: std::collections::HashSet<u32>,
    members: std::collections::HashSet<u32>,
    looked: Instant,
}

#[cfg(windows)]
impl Descent {
    fn new(strangers: std::collections::HashSet<u32>, first: u32) -> Self {
        Self { strangers, members: [first].into(), looked: Instant::now() }
    }

    /// Takes in new children and lets go of who has ended. Is anybody left? `all` are the numbers of all processes and
    /// of their parents.
    fn goes_on(&mut self, all: &[(u32, u32)]) -> bool {
        self.looked = Instant::now();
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

/// Starts a program as the desktop does. With the verb `runas` Windows asks the user first and gives it administrator
/// rights; a no is the error 1223. `args` goes to the program as it is.
#[cfg(windows)]
fn shell_start(
    program: &Path,
    args: &str,
    verb: &str,
    hidden: bool,
) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    // A thread of its own, because the call wants COM in the way of windows, which may not fit the caller.
    let work = || shell_start_here(program, args, verb, hidden);
    thread::scope(|scope| scope.spawn(work).join()).unwrap_or_else(|_| Err(std::io::Error::other("the start crashed")))
}

#[cfg(windows)]
fn shell_start_here(
    program: &Path,
    args: &str,
    verb: &str,
    hidden: bool,
) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, SW_HIDE, SW_SHOWNORMAL,
    };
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
    let folder = HSTRING::from(program.ancestors().last().unwrap_or(program));
    let (file, args, verb) = (HSTRING::from(program), HSTRING::from(args), HSTRING::from(verb));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: window,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        // Tests start console programs and shall not leave windows behind.
        nShow: if hidden || cfg!(test) { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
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

/// For programs with a window of their own, such as uninstallers: no time limit, and nothing is ever killed, half an
/// uninstall is worse than none. When a program wants administrator rights, Windows asks for them. Waits for all that
/// came from it, because many go on in a copy of themselves and the first process ends at once. The code is the one of
/// the first process.
///
/// `gone` says that the work is done, if there is a way to tell. Whatever still runs then does not hold us up for long.
/// `stop` only ends the waiting.
pub fn run_and_wait(
    program: &Path,
    args: &[&str],
    gone: Option<&dyn Fn() -> bool>,
    stop: &AtomicBool,
) -> Result<Output, RunError> {
    // An address such as steam://uninstall/1 goes to a launcher. It may run already, then ours ends at once.
    let launcher = args.iter().any(|arg| arg.contains("://"));
    Family::start(program, args)?.wait(launcher, gone, stop).map_err(RunError::Spawn)
}

/// After this time [`finish`] says once that it takes long.
const LONG: Duration = Duration::from_secs(600);

/// Runs a command that changes something, without a window, to its end. There is no way to end it early: a package
/// manager that dies between two packages can leave a computer that no longer starts. `slow` is called once after ten
/// minutes.
pub fn finish(program: &Path, args: &[&str], slow: &dyn Fn()) -> Result<Output, RunError> {
    if !program.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    // Into a file and not to us: when we end first, writing to us would fail, and that can end the command.
    let mut said = scratch().map_err(RunError::Spawn)?;
    let copy = || said.try_clone().map(Stdio::from).map_err(RunError::Spawn);
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(copy()?).stderr(copy()?);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let mut child = command.spawn().map_err(RunError::Spawn)?;
    let started = Instant::now();
    let mut told = false;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(RunError::Spawn)? {
            break status;
        }
        if !told && started.elapsed() > LONG {
            told = true;
            slow();
        }
        thread::sleep(Duration::from_millis(10));
    };
    Ok(Output { code: status.code(), stdout: last_lines(&mut said).unwrap_or_default(), ..Output::default() })
}

/// A file without a name that is gone with the last one who holds it.
#[cfg(unix)]
fn scratch() -> std::io::Result<File> {
    use std::os::fd::FromRawFd;
    // SAFETY: the name is a constant that ends with zero, it only shows up in /proc.
    let fd = unsafe { libc::memfd_create(c"output".as_ptr(), libc::MFD_CLOEXEC) };
    // SAFETY: a number that is not negative is a new file that belongs to us alone.
    if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(unsafe { File::from_raw_fd(fd) }) }
}

#[cfg(windows)]
fn scratch() -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::atomic::AtomicU32;
    use windows::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!("the-cleaner-{}-{}.log", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let mut options = File::options();
    options.read(true).write(true).create_new(true).custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0);
    options.open(std::env::temp_dir().join(name))
}

/// The last two lines that say something, that is where the reason stands.
fn last_lines(file: &mut File) -> std::io::Result<String> {
    const TAIL: u64 = 4096;
    let len = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let text = decode(&bytes);
    let lines: Vec<&str> = text.split(['\r', '\n']).map(str::trim).filter(|line| !line.is_empty()).collect();
    let last = lines[lines.len().saturating_sub(2)..].join(" ");
    let start = last.char_indices().rev().nth(299).map_or(0, |(at, _)| at);
    Ok(last[start..].to_owned())
}

/// Text for a console. The tools of Windows write it in the old encoding of the console, where an `ü` is no UTF-8.
fn decode(bytes: &[u8]) -> String {
    #[cfg(windows)]
    if std::str::from_utf8(bytes).is_err() {
        use windows::Win32::Globalization::{CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
        let mut wide = vec![0u16; bytes.len()];
        // SAFETY: both buffers are passed with their length, and no encoding makes more units than bytes.
        let len = unsafe { MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut wide)) };
        return String::from_utf16_lossy(wide.get(..len as usize).unwrap_or_default());
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Starts `program` with `args`. When the time is up or `stop` is set, the whole tree ends. Only for questions, never for
/// something that changes the system.
pub fn run(program: &Path, args: &[&str], limits: Limits, stop: &AtomicBool) -> Result<Output, RunError> {
    ask(program, args, Vars::default(), limits, stop, Heard::Output)
}

/// [`run`] with other variables than ours.
pub fn run_with(
    program: &Path,
    args: &[&str],
    vars: Vars,
    limits: Limits,
    stop: &AtomicBool,
) -> Result<Output, RunError> {
    ask(program, args, vars, limits, stop, Heard::Output)
}

/// Like [`run`], but the output is what the program writes as errors. For tools that answer that way, such as rpm.
#[cfg(unix)]
pub fn run_for_errors(program: &Path, args: &[&str], limits: Limits, stop: &AtomicBool) -> Result<Output, RunError> {
    ask(program, args, Vars::default(), limits, stop, Heard::Errors)
}

fn ask(
    program: &Path,
    args: &[&str],
    vars: Vars,
    limits: Limits,
    stop: &AtomicBool,
    heard: Heard,
) -> Result<Output, RunError> {
    let (mut child, tree) = start(program, args, vars, Some(heard))?;
    let pipe: Option<Box<dyn Read + Send>> = match heard {
        Heard::Output => child.stdout.take().map(|pipe| Box::new(pipe) as _),
        Heard::Errors => child.stderr.take().map(|pipe| Box::new(pipe) as _),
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

/// What [`show`] opens in another program of the desktop.
#[derive(Clone, Copy, Debug)]
pub enum Shown<'a> {
    /// In the file manager. The folder of a file when it is one: a file itself would be started.
    Folder(&'a Path),
    /// A file or folder with the program for it, as a double click does. Only what a person has picked right now.
    Open(&'a Path),
    /// Marked in the folder it is in. On Linux only that folder, there is no way that all file managers know.
    Reveal(&'a Path),
    /// In the editor of the system
    Text(&'a Path),
    /// A page of the Windows settings, `ms-settings:…`
    Settings(&'a str),
    /// The recycle bin, in the file manager
    Bin,
}

/// Opens something for the person and does not wait for it.
pub fn show(what: Shown) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let folder;
    #[cfg(windows)]
    let mut before = "";
    let there = |path: &Path| path.is_absolute() && path.symlink_metadata().is_ok();
    let target = match what {
        Shown::Open(path) if there(path) => path.as_os_str(),
        #[cfg(windows)]
        Shown::Reveal(path) if there(path) && path.parent().is_some() => {
            before = "/select,";
            path.as_os_str()
        }
        #[cfg(unix)]
        Shown::Reveal(path) if there(path) => path.parent().unwrap_or(path).as_os_str(),
        Shown::Open(_) | Shown::Reveal(_) => return Err(ErrorKind::NotFound.into()),
        Shown::Folder(path) => {
            folder = path.ancestors().find(|path| path.is_dir()).filter(|path| path.parent().is_some());
            folder.ok_or(ErrorKind::NotFound)?.as_os_str()
        }
        Shown::Text(path) if path.is_absolute() && path.is_file() => path.as_os_str(),
        Shown::Text(_) => return Err(ErrorKind::NotFound.into()),
        Shown::Settings(page) if cfg!(windows) && page.starts_with("ms-settings:") => page.as_ref(),
        Shown::Settings(_) => return Err(ErrorKind::Unsupported.into()),
        Shown::Bin => (if cfg!(windows) { "shell:RecycleBinFolder" } else { "trash:///" }).as_ref(),
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let system = windows_folder()?;
        let program = if matches!(what, Shown::Text(_)) { "System32\\notepad.exe" } else { "explorer.exe" };
        let mut command = Command::new(system.join(program));
        // Explorer reads its command line itself and would take a comma for the start of the next argument.
        // Nothing here can contain a quote, Windows allows none in names.
        let mut quoted = std::ffi::OsString::from(before);
        quoted.push("\"");
        // With a `/` in a path it opens the documents instead, without a word. Git and some lists write them like that.
        match target.to_str().filter(|_| !matches!(what, Shown::Settings(_) | Shown::Bin)) {
            Some(path) => quoted.push(path.replace('/', "\\")),
            None => quoted.push(target),
        }
        quoted.push("\"");
        command.raw_arg(quoted);
        command
    };
    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("/usr/bin/xdg-open");
        command.arg(target);
        command
    };
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::new(e.kind(), format!("{}: {e}", command.get_program().display())))?;
    // Somebody must take note of its end, otherwise it stays in the list of processes on Linux.
    thread::spawn(move || child.wait());
    Ok(())
}

/// Asks Windows. The variable `SystemRoot` comes from whoever started us and could name a folder with another
/// explorer.exe, which would then run with our rights.
#[cfg(windows)]
pub(crate) fn windows_folder() -> std::io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut name = [0; 260];
    // SAFETY: the call gets the memory with its length and says how much of it is filled.
    let length = unsafe { windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(Some(&mut name)) };
    match name.get(..length as usize) {
        Some(name) if length > 0 => Ok(std::ffi::OsString::from_wide(name).into()),
        _ => Err(std::io::Error::last_os_error()),
    }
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
    shell_start(program, args, verb, true).map_err(RunError::Spawn)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs itself once more with another `SystemRoot`.
    #[cfg(windows)]
    #[test]
    fn the_folder_of_windows_does_not_come_from_a_variable() {
        const AGAIN: &str = "CLEANER_TEST_AGAIN";
        let folder = windows_folder().unwrap();
        assert!(folder.join("explorer.exe").is_file(), "{}", folder.display());
        if std::env::var_os(AGAIN).is_none() {
            let name = "run::tests::the_folder_of_windows_does_not_come_from_a_variable";
            let dir = tempfile::tempdir().unwrap();
            let mut again = Command::new(std::env::current_exe().unwrap());
            again.args(["--exact", name]).env(AGAIN, "1").env("SystemRoot", dir.path());
            assert!(again.stdout(Stdio::null()).status().unwrap().success());
        }
    }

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
        let out = run_and_wait(&program, &args, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(out.code, Some(0));
        assert!(mark.exists(), "did not wait for the second process");
        assert!(run_and_wait(&program, &args, None, &AtomicBool::new(true)).unwrap().stopped);
    }

    /// A browser with a farewell page stays open, but the program is gone.
    #[test]
    fn what_stays_open_after_the_work_does_not_hold_us_up() {
        const OPEN: Duration = Duration::from_secs(7);
        let (program, args) = if cfg!(windows) {
            let ping = "start /b ping -n 8 127.0.0.1 >nul";
            (Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe"), ["/C", ping])
        } else {
            ("/bin/sh".into(), ["-c", "sleep 7 & exit 0"])
        };
        let started = Instant::now();
        run_and_wait(&program, &args, Some(&|| true), &AtomicBool::new(false)).unwrap();
        let waited = started.elapsed();
        // Nothing of the test stays behind.
        thread::sleep((OPEN + Duration::from_secs(1)).saturating_sub(waited));
        assert!(waited >= AFTERWARDS && waited < OPEN, "{waited:?}");
    }

    #[test]
    fn a_command_is_finished_and_its_last_words_are_kept() {
        let (program, args) = if cfg!(windows) {
            let line = "echo one& echo two& echo three 1>&2& exit 5";
            (Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe"), ["/C", line])
        } else {
            ("/bin/sh".into(), ["-c", "echo one; echo two; echo three >&2; exit 5"])
        };
        let out = finish(&program, &args, &|| {}).unwrap();
        assert_eq!((out.code, out.stdout.as_str()), (Some(5), "two three"));
        assert!(matches!(finish(Path::new("sleep"), &[], &|| {}), Err(RunError::NotAbsolute)));
    }

    /// The way for programs that want administrator rights. Here without the question, because nobody is there to answer
    /// it: with the verb `runas` only where we have the rights already, and Windows does not ask.
    #[cfg(windows)]
    #[test]
    fn system_a_program_started_by_the_desktop_is_followed_to_its_end() {
        let cmd = Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        let on_a_runner = std::env::var("CLEANER_SYSTEM_TESTS").is_ok_and(|on| on == "1");
        let verb = if on_a_runner && crate::context::is_elevated() { "runas" } else { "open" };
        // The second one starts the third and ends, while the first still runs. The third lives longest.
        let line = "(cmd /C \"start /b ping -n 6 127.0.0.1 >nul& ping -n 2 127.0.0.1 >nul\")& ping -n 2 127.0.0.1 >nul& exit 3";
        let started = Instant::now();
        let family = Family::by_the_desktop(&cmd, &["/C", line], verb).unwrap();
        let out = family.wait(false, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(out.code, Some(3));
        assert!(started.elapsed() > Duration::from_secs(4), "did not wait for the third process");
        let missing = shell_start(&cmd.with_file_name("surely-not-here.exe"), "", "open", true).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    }

    #[cfg(windows)]
    #[test]
    fn numbers_used_again_do_not_make_strangers_family() {
        let mut line = Descent::new([7, 8].into(), 10);
        // 8 is the child of an earlier process with the number 10. 11 and 12 are ours, 10 has ended already.
        assert!(line.goes_on(&[(7, 1), (8, 10), (11, 10), (12, 11)]));
        assert_eq!(line.members, [11, 12].into());
        // A new process gets the number 10 and has a child: both are strangers.
        assert!(line.goes_on(&[(10, 7), (13, 10), (12, 11)]));
        assert_eq!(line.members, [12].into());
        assert!(!line.goes_on(&[(10, 7), (13, 10)]));
    }

    #[cfg(unix)]
    #[test]
    fn only_what_is_asked_for_is_heard() {
        let (stop, args) = (AtomicBool::new(false), ["-c", "echo a; echo b >&2"]);
        assert_eq!(run(Path::new("/bin/sh"), &args, limits(5000), &stop).unwrap().stdout, "a\n");
        assert_eq!(run_for_errors(Path::new("/bin/sh"), &args, limits(5000), &stop).unwrap().stdout, "b\n");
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

    /// Only what is refused: the rest would open a window here.
    #[test]
    fn only_folders_texts_and_settings_can_be_shown() {
        let missing = std::env::temp_dir().join("surely-not-here.txt");
        assert!(show(Shown::Text(&missing)).is_err());
        assert!(show(Shown::Text(Path::new("Cargo.toml"))).is_err(), "not absolute");
        assert!(show(Shown::Folder(Path::new("relative/and/missing"))).is_err());
        assert!(show(Shown::Open(&missing)).is_err() && show(Shown::Reveal(&missing)).is_err());
        assert!(show(Shown::Open(Path::new("Cargo.toml"))).is_err(), "not absolute");
        assert!(show(Shown::Settings("https://example.com")).is_err());
        assert!(show(Shown::Settings("cmd.exe")).is_err());
    }
}
