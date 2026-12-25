//! The way on Windows. This side makes a named pipe with a random name that only this user and administrators may open,
//! then Windows asks the user and starts the helper, which connects. Both sides look up the process at the other end
//! and which program it is. The helper only identifies itself, so this side cannot act with its rights.
//!
//! The helper takes the folders of the user from the token of the process that asked. Its own environment would come
//! from the registry of whoever said yes, where every program of that user can write.

use super::{CLI, Link, lost};
use crate::context;
use crate::run::{self, RunError};
use crate::text::{Text, t};
use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::io::{self, BufReader, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_CANCELLED, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
    HLOCAL, LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_ACCESS_MASK, TOKEN_DUPLICATE,
    TOKEN_IMPERSONATE, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::Com::{CoCreateGuid, CoTaskMemFree};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessId, INFINITE, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForMultipleObjects,
    WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Profile, FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesCommon,
    FOLDERID_ProgramFilesCommonX86, FOLDERID_ProgramFilesX86, FOLDERID_Public, FOLDERID_System, FOLDERID_Windows,
    KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
};
use windows::core::{GUID, HRESULT, HSTRING, PCWSTR, PWSTR};

const PIPE: &str = r"\\.\pipe\the-cleaner-";
/// After the yes of the user the helper connects at once. A virus scanner may look at it before.
const PATIENCE: Duration = Duration::from_secs(60);
/// The window, which may ask the helper as well as the terminal program
const WINDOW: &str = "the-cleaner.exe";

/// Who asked: its token
pub(super) struct Caller {
    token: OwnedHandle,
}

pub(super) fn asks_in_terminal() -> bool {
    false
}

/// As Windows writes it for a process, so it can be compared with what it says about others. A substituted drive, which
/// the helper would not know, is already the real one there.
pub(super) fn own_path() -> io::Result<PathBuf> {
    // SAFETY: the pseudo handle of this process is always valid and needs no closing.
    path_of(unsafe { GetCurrentProcess() })
}

pub(super) fn call(program: &Path) -> Result<Option<Link>, Text> {
    call_with(program, &|args| run::helper(program, args, "runas"))
}

fn call_with(program: &Path, start: &dyn Fn(&str) -> Result<OwnedHandle, RunError>) -> Result<Option<Link>, Text> {
    let failed = |e: io::Error| Text::same(e.to_string());
    // 122 random bits. FILE_FLAG_FIRST_PIPE_INSTANCE fails if someone guessed them anyway.
    // SAFETY: nothing is passed.
    let id = unsafe { CoCreateGuid() }.map_err(|e| failed(io_error(e)))?;
    let id = format!("{:032x}", id.to_u128());
    let pipe = create(&format!("{PIPE}{id}")).map_err(failed)?;
    let helper = match start(&format!("helper {id} {}", std::process::id())) {
        Ok(helper) => helper,
        Err(RunError::Spawn(e)) if e.raw_os_error() == Some(ERROR_CANCELLED.0 as i32) => return Ok(None),
        Err(e) => return Err(Text::same(e.to_string())),
    };
    let end = Instant::now() + PATIENCE;
    let silent = || t("Der Helfer hat sich nicht gemeldet", "The helper did not answer");
    loop {
        pipe.connect(&helper, end).map_err(|_| silent())?;
        if is_our_helper(&pipe, &helper, program) {
            break;
        }
        // Someone else was faster. Out with him, the helper tries again until it gets through.
        // SAFETY: the handle is ours and open.
        let _ = unsafe { DisconnectNamedPipe(pipe.raw()) };
        if Instant::now() > end {
            return Err(silent());
        }
    }
    let pipe = Arc::new(pipe);
    let wait = move || {
        // SAFETY: the handle is ours and open. After the end of the pipe the helper is done with its work.
        unsafe { WaitForSingleObject(HANDLE(helper.as_raw_handle()), 5000) };
    };
    Ok(Some(Link { end: Box::new(wait), ..link(pipe) }))
}

fn link(pipe: Arc<Pipe>) -> Link {
    let reader = BufReader::new(Half(Arc::clone(&pipe)));
    Link { reader: Box::new(reader), writer: Box::new(Half(pipe)), end: Box::new(|| ()) }
}

/// Is the process at the other end the one we started, and is it our program?
fn is_our_helper(pipe: &Pipe, helper: &OwnedHandle, program: &Path) -> bool {
    let helper = HANDLE(helper.as_raw_handle());
    let mut client = 0;
    // SAFETY: both handles are ours and open, `client` is valid memory for the result.
    let started = unsafe {
        GetNamedPipeClientProcessId(pipe.raw(), &mut client).is_ok() && client != 0 && client == GetProcessId(helper)
    };
    started && path_of(helper).is_ok_and(|path| same(&path, program))
}

/// The helper: finds the pipe that was named, and refuses to talk to any other program than ours.
pub(super) fn accept(args: &[String]) -> Result<(Link, Caller), Text> {
    let (pipe, process) = connect(args)?;
    let mut token = HANDLE::default();
    let access: TOKEN_ACCESS_MASK = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE;
    // SAFETY: the process handle is ours and open, `token` is valid memory for the result.
    unsafe { OpenProcessToken(HANDLE(process.as_raw_handle()), access, &mut token) }
        .map_err(|e| Text::same(e.message()))?;
    // SAFETY: the token was just given to us, and nobody else closes it.
    let token = unsafe { OwnedHandle::from_raw_handle(token.0) };
    Ok((link(Arc::new(pipe)), Caller { token }))
}

fn connect(args: &[String]) -> Result<(Pipe, OwnedHandle), Text> {
    let strange = || t("Der Helfer läuft nur über The Cleaner", "The helper only runs through The Cleaner");
    let [id, caller] = args else { return Err(strange()) };
    let caller: u32 = caller.parse().map_err(|_| strange())?;
    // Only a name of ours: the path of a file or of another computer must not get through.
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(strange());
    }
    let name = HSTRING::from(format!("{PIPE}{id}"));
    let end = Instant::now() + Duration::from_secs(10);
    let pipe = loop {
        // SAFETY: `name` ends with zero and lives through the call.
        let opened = unsafe {
            CreateFileW(
                &name,
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                // The other side may ask who we are, but never act as us.
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                None,
            )
        };
        match opened {
            // SAFETY: the handle was just given to us, and nobody else closes it.
            Ok(handle) => break Pipe(unsafe { OwnedHandle::from_raw_handle(handle.0) }),
            // Busy, because someone else tries as well
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return Err(lost()),
        }
    };
    let mut server = 0;
    // SAFETY: the handle is ours and open, `server` is valid memory for the result.
    unsafe { GetNamedPipeServerProcessId(pipe.raw(), &mut server) }.map_err(|_| strange())?;
    if server != caller {
        return Err(strange());
    }
    // SAFETY: only numbers are passed.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, server) }
        .map_err(|_| strange())?;
    // SAFETY: the handle was just given to us, and nobody else closes it.
    let process = unsafe { OwnedHandle::from_raw_handle(process.0) };
    let program = path_of(HANDLE(process.as_raw_handle())).map_err(|_| strange())?;
    let own = own_path().map_err(|_| strange())?;
    if !is_ours(&program, &own) {
        return Err(strange());
    }
    Ok((pipe, process))
}

/// Our window or our terminal program, and right beside the helper
fn is_ours(program: &Path, own: &Path) -> bool {
    // The tests are both sides themselves.
    let test = cfg!(test) && same(program, own);
    test || [CLI, WINDOW].iter().any(|name| same(program, &own.with_file_name(name)))
}

fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Searches with the folders of the caller. The process itself, and with it what we start, gets an environment that
/// comes from the system alone.
pub(super) fn act_for(caller: Caller) -> Result<(), Text> {
    if !context::is_elevated() {
        return Err(t("Der Helfer braucht Adminrechte", "The helper needs administrator rights"));
    }
    let failed = |e: io::Error| Text::same(e.to_string());
    let shared = of_the_system().map_err(failed)?;
    let user = of_the_user(Some(HANDLE(caller.token.as_raw_handle()))).map_err(failed)?;
    let mut own = of_the_user(None).map_err(failed)?;
    // Uninstallers go on in a copy of themselves in the temp folder. In the one of the user any program could swap it.
    let temp = format!(r"{}\Temp", shared["WINDIR"]);
    own.extend([("TEMP".into(), temp.clone()), ("TMP".into(), temp)]);
    own.extend(shared.clone());

    // SAFETY: on Windows the environment may be changed at any time, the system guards it.
    unsafe {
        for (name, _) in std::env::vars_os() {
            // "=C:" is the folder of a drive, no variable
            if !name.to_string_lossy().starts_with('=') {
                std::env::remove_var(name);
            }
        }
        own.iter().for_each(|(name, value)| std::env::set_var(name, value));
    }
    std::env::set_current_dir(&shared["WINDIR"]).map_err(failed)?;
    context::act_for(user.into_iter().chain(shared).collect());
    Ok(())
}

/// The variables that name folders of the computer, and what programs need to start
fn of_the_system() -> io::Result<HashMap<String, String>> {
    let windows = folder(&FOLDERID_Windows, None)?;
    let system = folder(&FOLDERID_System, None)?;
    let programs = folder(&FOLDERID_ProgramFiles, None)?;
    let common = folder(&FOLDERID_ProgramFilesCommon, None)?;
    let data = folder(&FOLDERID_ProgramData, None)?;
    let mut vars = HashMap::from([
        ("SYSTEMDRIVE", windows.chars().take(2).collect()),
        ("COMSPEC", format!(r"{system}\cmd.exe")),
        ("PATH", format!(r"{system};{windows};{system}\Wbem;{system}\WindowsPowerShell\v1.0")),
        ("PATHEXT", ".COM;.EXE;.BAT;.CMD".to_owned()),
        ("OS", "Windows_NT".to_owned()),
        ("PUBLIC", folder(&FOLDERID_Public, None)?),
        ("ALLUSERSPROFILE", data.clone()),
        ("PROGRAMDATA", data),
        ("PROGRAMFILES", programs.clone()),
        ("PROGRAMW6432", programs),
        ("COMMONPROGRAMFILES", common.clone()),
        ("COMMONPROGRAMW6432", common),
        ("WINDIR", windows.clone()),
        ("SYSTEMROOT", windows),
    ]);
    for (name, id) in
        [("PROGRAMFILES(X86)", &FOLDERID_ProgramFilesX86), ("COMMONPROGRAMFILES(X86)", &FOLDERID_ProgramFilesCommonX86)]
    {
        if let Ok(path) = folder(id, None) {
            vars.insert(name, path);
        }
    }
    Ok(vars.into_iter().map(|(name, value)| (name.to_owned(), value)).collect())
}

/// The folders of the user with this token, or of this process. Only administrators can move a profile. The user can
/// move the folders in it, and every program of his with him, so with these rights we do not ask where they are.
fn of_the_user(token: Option<HANDLE>) -> io::Result<HashMap<String, String>> {
    let profile = folder(&FOLDERID_Profile, token)?;
    let (drive, path) = profile.split_at_checked(2).unwrap_or(("", &profile));
    let local = format!(r"{profile}\AppData\Local");
    let temp = format!(r"{local}\Temp");
    Ok([
        ("HOMEDRIVE", drive.to_owned()),
        ("HOMEPATH", path.to_owned()),
        ("APPDATA", format!(r"{profile}\AppData\Roaming")),
        ("TEMP", temp.clone()),
        ("TMP", temp),
        ("LOCALAPPDATA", local),
        ("USERPROFILE", profile.clone()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect())
}

fn folder(id: &GUID, token: Option<HANDLE>) -> io::Result<String> {
    // SAFETY: `id` and the token live through the call.
    let text = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, token) }.map_err(io_error)?;
    // SAFETY: Windows returned a text that ends with zero.
    let path = unsafe { text.to_string() };
    // SAFETY: the memory is ours to free, and nobody uses `text` after this.
    unsafe { CoTaskMemFree(Some(text.0.cast())) };
    path.map_err(io::Error::other)
}

fn path_of(process: HANDLE) -> io::Result<PathBuf> {
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is valid memory of the length that is passed.
    unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }
        .map_err(io_error)?;
    Ok(OsString::from_wide(&buf[..len as usize]).into())
}

/// The ID of the account this process runs as (`S-1-5-21-…`)
pub(crate) fn own_sid() -> io::Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: the pseudo handle of this process is always valid, `token` is valid memory for the result.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.map_err(io_error)?;
    // SAFETY: the token was just given to us, and nobody else closes it.
    let _close = unsafe { OwnedHandle::from_raw_handle(token.0) };
    // u64, so the structure at the start is aligned. Larger than any account needs.
    let mut user = [0u64; 32];
    let mut len = 0;
    // SAFETY: `user` is valid memory of the size that is passed.
    unsafe {
        GetTokenInformation(token, TokenUser, Some(user.as_mut_ptr().cast()), size_of_val(&user) as u32, &mut len)
    }
    .map_err(io_error)?;
    // SAFETY: the call above filled in this structure, `user` is aligned for it and lives on.
    let account = unsafe { user.as_ptr().cast::<TOKEN_USER>().as_ref() }.ok_or(io::ErrorKind::InvalidData)?;
    let mut text = PWSTR::null();
    // SAFETY: the SID points into `user`, `text` is valid memory for the result.
    unsafe { ConvertSidToStringSidW(account.User.Sid, &mut text) }.map_err(io_error)?;
    let _free = Local(text.0.cast());
    // SAFETY: Windows returned a text that ends with zero.
    unsafe { text.to_string() }.map_err(io::Error::other)
}

/// One pipe for one connection. Only this user and administrators may open it, and nobody from another computer. The
/// helper may belong to another account, when an administrator typed in his password.
fn create(name: &str) -> io::Result<Pipe> {
    let rules = HSTRING::from(format!("D:P(A;;GA;;;{})(A;;GA;;;BA)", own_sid()?));
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `rules` ends with zero, `descriptor` is valid memory for the result.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(rules.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .map_err(io_error)?;
    let _free = Local(descriptor.0);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    // SAFETY: the name and `attributes` with what it points to live through the call.
    let handle = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            64 * 1024,
            0,
            Some(&attributes),
        )
    };
    if handle.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the handle was just given to us, and nobody else closes it.
    Ok(Pipe(unsafe { OwnedHandle::from_raw_handle(handle.0) }))
}

/// Opened for overlapped calls, because one thread waits for words while another one speaks. On an ordinary handle the
/// second would wait for the first.
struct Pipe(OwnedHandle);

impl Pipe {
    fn raw(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    /// Waits until somebody connects. An error when `helper` ends before, or at `end`.
    fn connect(&self, helper: &OwnedHandle, end: Instant) -> io::Result<()> {
        // SAFETY: `finish` keeps the structure until the call is over.
        match self.finish(Some((helper, end)), |io| unsafe { ConnectNamedPipe(self.raw(), Some(io)) }) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED.0 as i32) => Ok(()),
            done => done.map(|_| ()),
        }
    }

    /// Starts a call and waits for its end. Never returns before, so the memory it uses may live on the stack.
    fn finish(
        &self,
        only_while: Option<(&OwnedHandle, Instant)>,
        start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> io::Result<usize> {
        // SAFETY: no pointers are passed.
        let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(io_error)?;
        // SAFETY: the handle was just given to us, and nobody else closes it.
        let _close = unsafe { OwnedHandle::from_raw_handle(event.0) };
        let mut call = OVERLAPPED { hEvent: event, ..Default::default() };
        match start(&mut call) {
            Err(e) if e.code() != HRESULT::from_win32(ERROR_IO_PENDING.0) => return Err(io_error(e)),
            _ => {}
        }
        if let Some((process, end)) = only_while {
            let left = end.saturating_duration_since(Instant::now()).as_millis().min(u128::from(INFINITE - 1)) as u32;
            // SAFETY: both handles are open.
            let first = unsafe { WaitForMultipleObjects(&[event, HANDLE(process.as_raw_handle())], false, left) };
            if first != WAIT_OBJECT_0 {
                // SAFETY: the call belongs to this handle. Whether it was over already shows below.
                let _ = unsafe { CancelIoEx(self.raw(), Some(&call)) };
            }
        }
        let mut len = 0;
        // SAFETY: `call` belongs to this handle and lives on. `true` waits until the call is over.
        unsafe { GetOverlappedResult(self.raw(), &call, &mut len, true) }.map_err(io_error)?;
        Ok(len as usize)
    }
}

/// One of the two directions
struct Half(Arc<Pipe>);

impl Read for Half {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let pipe = &self.0;
        // SAFETY: `finish` returns only when the call is over, so long both `buf` and the structure live.
        match pipe.finish(None, |io| unsafe { ReadFile(pipe.raw(), Some(buf), None, Some(io)) }) {
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE.0 as i32) => Ok(0),
            done => done,
        }
    }
}

impl Write for Half {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let pipe = &self.0;
        // SAFETY: as in `read`.
        pipe.finish(None, |io| unsafe { WriteFile(pipe.raw(), Some(buf), None, Some(io)) })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Memory that Windows wants back with LocalFree.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer comes from a call that documents LocalFree, and is freed only here.
        let _ = unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

/// With the number of the system, so it can be compared.
fn io_error(error: windows::core::Error) -> io::Error {
    match error.code().0 as u32 {
        code if code >> 16 == 0x8007 => io::Error::from_raw_os_error((code & 0xFFFF) as i32),
        _ => io::Error::other(error),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Job, ask, serve};
    use super::*;
    use crate::finding::{Done, Report};
    use crate::progress::Progress;
    use crate::scan::Wanted;

    /// Starts this test program again, which runs only [`the_other_side`] with the arguments of the helper.
    fn start(args: &str, verb: &str) -> Result<OwnedHandle, RunError> {
        let filter = "elevate::system::tests::the_other_side --exact --nocapture";
        run::helper(&own_path().unwrap(), &format!("{filter} {args}"), verb)
    }

    /// Does nothing unless it is started by one of the tests below.
    #[test]
    fn the_other_side() {
        let args: Vec<String> = std::env::args().skip_while(|arg| arg != "helper").skip(1).collect();
        if args.is_empty() {
            return;
        }
        let (link, caller) = accept(&args).unwrap();
        if context::is_elevated() {
            // The real one: takes on the folders of the caller, searches, and finds nothing with such an ID.
            let _ = serve(link, || act_for(caller), super::super::work);
            return;
        }
        // The same token as ours, so the same folders.
        let user = of_the_user(Some(HANDLE(caller.token.as_raw_handle()))).unwrap();
        let check = |job, progress: &Progress| {
            let Job::Undo { run } = job else { panic!("another job") };
            progress.follow((0, 0), (run, 1));
            while !progress.cancelled() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let id = user["USERPROFILE"].clone();
            Report { run, done: vec![Done { id, bytes: 7, count: 1 }], open: Vec::new() }
        };
        let _ = serve(link, || Ok(()), check);
    }

    #[test]
    fn two_processes_find_each_other_and_cancelling_gets_through() {
        if context::is_elevated() {
            return; // the test below does more
        }
        let link = call_with(&own_path().unwrap(), &|args| start(args, "open")).unwrap().expect("a connection");
        let progress = Progress::new();
        let report = std::thread::scope(|scope| {
            scope.spawn(|| {
                let end = Instant::now() + PATIENCE;
                while progress.done().0 == 0 && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(5));
                }
                progress.cancel();
            });
            ask(link, &Job::Undo { run: 42 }, &progress)
        });
        let report = report.unwrap().expect("a report");
        assert_eq!((report.run, progress.done()), (42, (42, 1)));
        assert!(
            report.done[0].id.eq_ignore_ascii_case(&std::env::var("USERPROFILE").unwrap()),
            "the token of the user"
        );
    }

    /// With administrator rights and the question of Windows, which the runners of GitHub answer by themselves.
    #[test]
    fn system_the_helper_works_with_administrator_rights() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let link = call_with(&own_path().unwrap(), &|args| start(args, "runas")).unwrap().expect("a yes");
        let dumps = Path::new(&std::env::var("WINDIR").unwrap()).join("Minidump");
        std::fs::create_dir_all(&dumps).unwrap();
        let dump = dumps.join("the-cleaner-test.dmp");
        crate::journal::write_fixture(&dump, "x");
        let ids = ["own:minidump-system", "own:surely-not-here", "background:service:Surely Not Here=off"];
        let job = Job::Sweep { ids: ids.map(str::to_owned).to_vec(), wanted: Wanted::all(), log: true };
        let progress = Progress::new();
        let report = ask(link, &job, &progress).unwrap().expect("a report");
        assert_eq!(report.done.iter().map(|done| done.id.as_str()).collect::<Vec<_>>(), ids[..1], "{report:?}");
        assert!(!dump.exists() && progress.done().1 == 1);
        assert_eq!(report.open.iter().map(|open| open.id.as_str()).collect::<Vec<_>>(), ids[1..], "{report:?}");
        assert!(report.open.iter().all(|open| open.why.en.contains("Not found again")), "{report:?}");
    }

    #[test]
    fn a_stranger_at_the_pipe_is_thrown_out() {
        let name = format!("{PIPE}{:032x}", crate::journal::new_run());
        let pipe = create(&name).unwrap();
        assert!(create(&name).is_err(), "the name belongs to the first");
        // We are the client ourselves: our program, but not the process that was started.
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        // SAFETY: only numbers are passed.
        let own = unsafe { OpenProcess(access, false, std::process::id()) }.unwrap();
        // SAFETY: the handle was just given to us, and nobody else closes it.
        let own = unsafe { OwnedHandle::from_raw_handle(own.0) };
        let helper = start("nothing", "open").unwrap();
        let id = name.strip_prefix(PIPE).unwrap().to_owned();
        let pid = std::process::id().to_string();
        let (_client, _) = connect(&[id, pid]).unwrap();
        pipe.connect(&own, Instant::now() + Duration::from_secs(5)).unwrap();
        assert!(!is_our_helper(&pipe, &helper, &own_path().unwrap()), "another process");
        assert!(!is_our_helper(&pipe, &own, Path::new(r"C:\Windows\System32\cmd.exe")), "another program");
        assert!(is_our_helper(&pipe, &own, &own_path().unwrap()));
    }

    #[test]
    fn the_helper_talks_only_to_our_programs() {
        let words = |list: &[&str]| list.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
        let id = "0123456789abcdef0123456789abcdef";
        for odd in [&[][..], &[id], &[r"..\..\C$\x", "1"], &[id, "x"], &[&id[1..], "1"]] {
            assert!(connect(&words(odd)).is_err());
        }
        // A pipe of ours, but another process is named as the one that asked.
        let name = format!("{:032x}", crate::journal::new_run());
        let _pipe = create(&format!("{PIPE}{name}")).unwrap();
        assert!(connect(&words(&[&name, "4"])).is_err());

        let own = Path::new(r"C:\Programs\The Cleaner\the-cleaner-cli.exe");
        assert!(is_ours(Path::new(r"c:\programs\the cleaner\The-Cleaner.exe"), own));
        assert!(!is_ours(Path::new(r"C:\Programs\The Cleaner\other.exe"), own));
        assert!(!is_ours(Path::new(r"C:\Users\me\the-cleaner.exe"), own));
    }

    #[test]
    fn the_folders_are_the_ones_the_environment_names() {
        let known: HashMap<String, String> =
            of_the_system().unwrap().into_iter().chain(of_the_user(None).unwrap()).collect();
        for name in ["USERPROFILE", "PROGRAMDATA", "PROGRAMFILES", "WINDIR", "SYSTEMDRIVE"] {
            assert!(known[name].eq_ignore_ascii_case(&std::env::var(name).unwrap()), "{name}");
        }
    }
}
