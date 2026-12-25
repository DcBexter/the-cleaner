//! The way on Windows. This side makes a named pipe with a random name that only this user and administrators may open,
//! then Windows asks the user and starts the helper, which connects. Both sides look up the process at the other end
//! and which program it is. The helper only identifies itself, so this side cannot act with its rights.
//!
//! The helper takes the folders of the user from the token of the process that asked. Its own environment would come
//! from the registry of whoever said yes, where every program of that user can write.

use super::{CLI, Link, WINDOW, closed_folder, lost, no_rights};
use crate::context::{self, User};
use crate::run::{self, RunError};
use crate::sweep::rights;
use crate::text::{Text, t};
use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::io::{self, BufReader, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_CANCELLED, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
    HLOCAL, LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetTokenInformation, ImpersonateLoggedOnUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    SetKernelObjectSecurity, TOKEN_ACCESS_MASK, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_IMPERSONATE, TOKEN_QUERY,
    TOKEN_READ_CONTROL, TOKEN_WRITE_DAC, TokenElevation,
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
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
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
/// What the helper may do with the token of the process that asked: read it, and take on its rights
const TOKEN: TOKEN_ACCESS_MASK = TOKEN_ACCESS_MASK(TOKEN_QUERY.0 | TOKEN_DUPLICATE.0 | TOKEN_IMPERSONATE.0);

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
        no_rights()
    };
    Ok(Some(Link { end: Box::new(wait), ..link(pipe) }))
}

fn link(pipe: Arc<Pipe>) -> Link {
    let reader = BufReader::new(Half(Arc::clone(&pipe)));
    Link { reader: Box::new(reader), writer: Box::new(Half(pipe)), end: Box::new(no_rights) }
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
pub(super) fn accept(args: &[String]) -> Result<(Link, User), Text> {
    let (pipe, process) = connect(args)?;
    let user = token_of(HANDLE(process.as_raw_handle())).map_err(super::failed)?;
    Ok((link(Arc::new(pipe)), user))
}

/// `process` must be open.
fn token_of(process: HANDLE) -> io::Result<User> {
    let mut token = HANDLE::default();
    // SAFETY: the caller holds the process, `token` is valid memory for the result.
    unsafe { OpenProcessToken(process, TOKEN, &mut token) }.map_err(io_error)?;
    // SAFETY: the token was just given to us, and nobody else closes it.
    Ok(unsafe { OwnedHandle::from_raw_handle(token.0) })
}

/// Has the caller administrator rights himself?
pub(super) fn has_rights(user: &User) -> bool {
    let mut elevation = TOKEN_ELEVATION::default();
    let (size, mut len) = (size_of::<TOKEN_ELEVATION>() as u32, 0);
    // SAFETY: the token is open, `elevation` is valid memory of the size that is passed.
    let asked = unsafe {
        let answer = Some((&raw mut elevation).cast());
        GetTokenInformation(HANDLE(user.as_raw_handle()), TokenElevation, answer, size, &mut len)
    };
    asked.is_ok() && elevation.TokenIsElevated != 0
}

/// Runs `f` with the rights of this user, on a thread of its own that ends with it. `None` when that does not work.
pub(super) fn as_caller<T: Send>(user: &User, f: impl FnOnce() -> T + Send) -> Option<T> {
    // SAFETY: the token is open, and only this one thread changes.
    let less = || unsafe { ImpersonateLoggedOnUser(HANDLE(user.as_raw_handle())) }.is_ok();
    thread::scope(|scope| scope.spawn(|| less().then(f)).join().ok().flatten())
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
    let process = open(server).map_err(|_| strange())?;
    let program = path_of(HANDLE(process.as_raw_handle())).map_err(|_| strange())?;
    let own = own_path().map_err(|_| strange())?;
    if !is_ours(&program, &own) {
        return Err(strange());
    }
    Ok((pipe, process))
}

fn open(process: u32) -> io::Result<OwnedHandle> {
    // SAFETY: only numbers are passed.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, process) };
    // SAFETY: the handle was just given to us, and nobody else closes it.
    Ok(unsafe { OwnedHandle::from_raw_handle(process.map_err(io_error)?.0) })
}

/// Our window or our terminal program right beside the helper, or the same file: one of them alone is both sides.
fn is_ours(program: &Path, own: &Path) -> bool {
    same(program, own) || [CLI, WINDOW].iter().any(|name| same(program, &own.with_file_name(name)))
}

fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Searches with the folders of the caller. The process itself, and with it what we start, gets an environment that
/// comes from the system alone.
pub(super) fn act_for(caller: User) -> Result<(), Text> {
    let failed = super::failed;
    if !context::is_elevated() {
        return Err(t("Der Helfer braucht Adminrechte", "The helper needs administrator rights"));
    }
    let shared = only_the_system().map_err(failed)?;
    let user = of_the_user(Some(HANDLE(caller.as_raw_handle()))).map_err(failed)?;
    let mut own = of_the_user(None).map_err(failed)?;
    let temp = temp(&shared)?;
    own.extend([("TEMP".into(), temp.clone()), ("TMP".into(), temp)]);
    set(&own);
    std::env::set_current_dir(&shared["WINDIR"]).map_err(failed)?;
    context::act_for(caller, user.into_iter().chain(shared).collect());
    Ok(())
}

/// Sets variables of this process.
fn set(vars: &HashMap<String, String>) {
    // SAFETY: on Windows the environment may be changed at any time, the system guards it.
    vars.iter().for_each(|(name, value)| unsafe { std::env::set_var(name, value) });
}

/// Empties the environment, and fills it with what the system says about itself.
fn only_the_system() -> io::Result<HashMap<String, String>> {
    for (name, _) in std::env::vars_os() {
        // "=C:" is the folder of a drive, no variable
        if !name.to_string_lossy().starts_with('=') {
            // SAFETY: as in `set`.
            unsafe { std::env::remove_var(name) };
        }
    }
    set(&base()?);
    let shared = of_the_system()?;
    set(&shared);
    Ok(shared)
}

/// Where Windows itself is. It puts the paths of all other folders together with these variables, takes them from the
/// environment of the process, and keeps the first answer until the process ends. Every program of the user can preset
/// them, so with administrator rights they are set from here before the first question.
fn base() -> io::Result<HashMap<String, String>> {
    let mut buf = [0u16; 260];
    // SAFETY: `buf` is passed with its length.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    let windows = buf.get(..len).filter(|text| !text.is_empty()).ok_or_else(io::Error::last_os_error)?;
    let windows = String::from_utf16(windows).map_err(io::Error::other)?;
    let drive = windows.chars().take(2).collect();
    let vars = [("SYSTEMDRIVE", drive), ("SYSTEMROOT", windows.clone()), ("WINDIR", windows)];
    Ok(vars.map(|(name, value)| (name.to_owned(), value)).into())
}

/// For a process that has administrator rights without being the helper: the folders of the computer come from the
/// system, not from the environment. The rest of it stays.
pub(super) fn know_the_system() {
    let Ok(base) = base() else { return };
    set(&base);
    if let Ok(mut shared) = of_the_system() {
        shared.retain(|name, _| !FOR_PROGRAMS.contains(&name.as_str()));
        set(&shared);
    }
}

/// The temp folder for the helper and what it starts. DISM and uninstallers go on with files they put there, so nobody
/// else may put any there: in the one of the user every program could, in `C:\Windows\Temp` every user.
fn temp(system: &HashMap<String, String>) -> Result<String, Text> {
    let of_windows = format!(r"{}\SystemTemp", system["WINDIR"]);
    if rights::only_admins(Path::new(&of_windows)).unwrap_or(false) {
        return Ok(of_windows);
    }
    let ours = format!(r"{}\The Cleaner", system["PROGRAMDATA"]);
    closed_folder(Path::new(&ours), true)?;
    let temp = format!(r"{ours}\temp");
    closed_folder(Path::new(&temp), false)?;
    Ok(temp)
}

/// Those from [`of_the_system`] that are no folder
const FOR_PROGRAMS: [&str; 4] = ["COMSPEC", "PATH", "PATHEXT", "OS"];

/// The variables that name folders of the computer, and what programs need to start. [`base`] has to be set.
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

/// The access rules in this text, as Windows wants them
fn descriptor(rules: &str) -> io::Result<Local> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the text ends with zero and lives through the call, `descriptor` is valid memory for the result.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(rules),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .map_err(io_error)?;
    Ok(Local(descriptor.0))
}

/// When an administrator types in his password for somebody without these rights, the helper belongs to another account,
/// and Windows shows it neither the process of this side nor its token. So this side allows it.
fn let_administrators_see() -> io::Result<()> {
    // SAFETY: the pseudo handle of this process is always valid.
    let process = unsafe { GetCurrentProcess() };
    let mut token = HANDLE::default();
    // SAFETY: as above, `token` is valid memory for the result.
    unsafe { OpenProcessToken(process, TOKEN_READ_CONTROL | TOKEN_WRITE_DAC, &mut token) }.map_err(io_error)?;
    // SAFETY: the token was just given to us, and nobody else closes it.
    let token = unsafe { OwnedHandle::from_raw_handle(token.0) };
    allow_administrators(process, (PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE).0)?;
    allow_administrators(HANDLE(token.as_raw_handle()), TOKEN.0)
}

/// Adds these rights for administrators to an object of ours. `object` must be open.
fn allow_administrators(object: HANDLE, rights: u32) -> io::Result<()> {
    let mut old = PSECURITY_DESCRIPTOR::default();
    let what = DACL_SECURITY_INFORMATION;
    // SAFETY: the caller holds the object, `old` is valid memory for the result.
    unsafe { GetSecurityInfo(object, SE_KERNEL_OBJECT, what, None, None, None, None, Some(&mut old)) }
        .ok()
        .map_err(io_error)?;
    let old = Local(old.0);
    let mut text = PWSTR::null();
    // SAFETY: `old` still lives, `text` is valid memory for the result.
    unsafe {
        let old = PSECURITY_DESCRIPTOR(old.0);
        ConvertSecurityDescriptorToStringSecurityDescriptorW(old, SDDL_REVISION_1, what, &mut text, None)
    }
    .map_err(io_error)?;
    let _free = Local(text.0.cast());
    // SAFETY: Windows returned a text that ends with zero.
    let rules = unsafe { text.to_string() }.map_err(io::Error::other)?;
    let new = descriptor(&format!("{rules}(A;;{rights:#x};;;BA)"))?;
    // SAFETY: the caller holds the object, and `new` lives through the call.
    unsafe { SetKernelObjectSecurity(object, what, PSECURITY_DESCRIPTOR(new.0)) }.map_err(io_error)
}

/// One pipe for one connection. Only this user and administrators may open it, and nobody from another computer. The
/// helper may belong to another account, when an administrator typed in his password.
fn create(name: &str) -> io::Result<Pipe> {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Without it only the usual case works: the helper belongs to the same account.
        let _ = let_administrators_see();
    });
    let descriptor = descriptor(&format!("D:P(A;;GA;;;{})(A;;GA;;;BA)", rights::account()))?;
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
pub(super) mod tests {
    use super::super::{Job, ask, serve};
    use super::*;
    use crate::run::{Limits, run};
    use crate::sweep::files::may_delete_in;
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicBool;
    use windows::Win32::Security::{CreateRestrictedToken, LUA_TOKEN};

    /// Us without administrator rights, whether we have any or not.
    pub(in super::super) fn ordinary_user(_folder: &Path) -> Option<User> {
        // SAFETY: the pseudo handle of this process is always valid.
        let own = token_of(unsafe { GetCurrentProcess() }).unwrap();
        let mut less = HANDLE::default();
        // SAFETY: the token is open, `less` is valid memory for the result.
        unsafe { CreateRestrictedToken(HANDLE(own.as_raw_handle()), LUA_TOKEN, None, None, None, &mut less) }.unwrap();
        // SAFETY: the token was just given to us, and nobody else closes it.
        Some(unsafe { OwnedHandle::from_raw_handle(less.0) })
    }

    /// Runs one test of this program again with a changed environment, and returns what it printed. cmd sets the
    /// variables, because `run` hands on ours.
    fn again(vars: &[(&str, &str)], test: &str) -> String {
        let own = own_path().unwrap();
        let set: Vec<String> = vars.iter().flat_map(|(k, v)| ["set".into(), format!("{k}={v}&&")]).collect();
        let mut args = vec!["/D", "/C"];
        args.extend(set.iter().map(String::as_str));
        args.extend([own.to_str().unwrap(), "--exact", test, "--show-output"]);
        let limits = Limits { timeout: Duration::from_secs(60), max_output: 64 * 1024 };
        let cmd = std::env::var("COMSPEC").unwrap();
        let out = run(Path::new(&cmd), &args, limits, &AtomicBool::new(false)).unwrap();
        assert!(out.success(), "{}", out.stdout);
        out.stdout
    }

    /// Every program of the user can write to `HKCU\Environment`, and what is started with administrator rights gets it.
    #[test]
    fn the_folders_do_not_come_from_a_preset_environment() {
        const EVIL: &str = r"X:\evil";
        const RIGHT: &str = "the folders are right";
        if std::env::var("SYSTEMDRIVE").is_ok_and(|drive| drive == EVIL) {
            if std::env::var_os("CLEANER_TEST_HELPER").is_some() {
                only_the_system().unwrap();
            } else {
                know_the_system();
            }
            let vars = ["SYSTEMDRIVE", "PROGRAMDATA", "PUBLIC", "WINDIR"].map(|name| std::env::var(name).unwrap());
            assert!(vars.iter().all(|value| !value.starts_with(EVIL)), "{vars:?}");
            assert_eq!(folder(&FOLDERID_ProgramData, None).unwrap(), vars[1]);
            println!("{RIGHT}");
            return;
        }
        let test = "elevate::system::tests::the_folders_do_not_come_from_a_preset_environment";
        let preset = [("SYSTEMDRIVE", EVIL), ("ProgramData", EVIL)];
        assert!(again(&preset, test).contains(RIGHT));
        assert!(again(&[preset[0], preset[1], ("CLEANER_TEST_HELPER", "1")], test).contains(RIGHT));
    }

    #[test]
    fn nobody_else_can_put_something_into_the_temp_folder() {
        let system = of_the_system().unwrap();
        let shared = PathBuf::from(format!(r"{}\Temp", system["WINDIR"]));
        assert!(!rights::only_admins(&shared).unwrap_or(false), "open to every user");
        // Where Windows has none of its own, one is made, and that only with administrator rights.
        if context::is_elevated() || rights::only_admins(Path::new(r"C:\Windows\SystemTemp")).unwrap_or(false) {
            assert!(rights::only_admins(Path::new(&temp(&system).unwrap())).unwrap());
        }
    }

    /// The folder for history and backups, on the runners of GitHub: ours is closed, one that others can write to is
    /// refused.
    #[test]
    fn system_a_folder_open_to_others_is_refused() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let data = PathBuf::from(folder(&FOLDERID_ProgramData, None).unwrap());
        let ours = data.join(format!("The Cleaner Test {}", crate::journal::new_run()));
        closed_folder(&ours, true).unwrap();
        closed_folder(&ours, true).unwrap();
        let user = ordinary_user(&ours).unwrap();
        assert!(!super::as_caller(&user, || may_delete_in(&ours)).unwrap());
        let limits = Limits { timeout: Duration::from_secs(60), max_output: 1000 };
        let icacls = PathBuf::from(folder(&FOLDERID_System, None).unwrap()).join("icacls.exe");
        let args = [ours.to_str().unwrap(), "/grant", "*S-1-5-32-545:(OI)(CI)M"];
        assert!(run(&icacls, &args, limits, &AtomicBool::new(false)).unwrap().success());
        assert!(closed_folder(&ours, true).is_err_and(|why| why.en.contains("Delete it")));
        assert!(super::as_caller(&user, || may_delete_in(&ours)).unwrap(), "that is what it is about");
    }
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
        let user = of_the_user(Some(HANDLE(caller.as_raw_handle()))).unwrap();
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
        let stamps = BTreeMap::new();
        let job = Job::Sweep { ids: ids.map(str::to_owned).to_vec(), stamps, wanted: Wanted::all(), log: true };
        let progress = Progress::new();
        let report = ask(link, &job, &progress).unwrap().expect("a report");
        assert_eq!(report.done.iter().map(|done| done.id.as_str()).collect::<Vec<_>>(), ids[..1], "{report:?}");
        assert!(!dump.exists() && progress.done().1 == 1);
        assert_eq!(report.open.iter().map(|open| open.id.as_str()).collect::<Vec<_>>(), ids[1..], "{report:?}");
        assert!(report.open.iter().all(|open| open.why.en.contains("Not found again")), "{report:?}");

        let log =
            PathBuf::from(folder(&FOLDERID_ProgramData, None).unwrap()).join(r"The Cleaner\history\history.jsonl");
        assert!(log.is_file(), "the history of the administrators");
        let link = call_with(&own_path().unwrap(), &|args| start(args, "runas")).unwrap().expect("a yes");
        let report = ask(link, &Job::Clear, &progress).unwrap().expect("a report");
        assert!(report.open.is_empty() && !log.exists(), "{report:?}");
    }

    /// Plays the window of an ordinary user, when the test below starts it as one. It does nothing otherwise.
    #[test]
    fn another_account() {
        let Some(id) = std::env::args().skip_while(|arg| arg != "caller").nth(1) else { return };
        let pipe = create(&format!("{PIPE}{id}")).unwrap();
        crate::journal::write_fixture(
            &own_path().unwrap().with_file_name("caller.pid"),
            &std::process::id().to_string(),
        );
        pipe.connect(&open(std::process::id()).unwrap(), Instant::now() + PATIENCE).unwrap();
        // Until the other side is done
        let _ = link(Arc::new(pipe)).reader.read(&mut [0]);
    }

    /// Somebody without administrator rights asked, and an administrator typed in his password: the helper belongs to
    /// another account than the window. Here with an account made for it, on the runners of GitHub.
    #[test]
    fn system_the_helper_of_another_account_knows_who_asked() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let windows = PathBuf::from(folder(&FOLDERID_System, None).unwrap());
        let said = |name: &str, args: &[&str]| {
            let limits = Limits { timeout: Duration::from_secs(60), max_output: 10_000 };
            run(&windows.join(name), args, limits, &AtomicBool::new(false)).unwrap()
        };
        let tool = |name: &str, args: &[&str]| said(name, args).success();
        let own = own_path().unwrap();
        let (window, pid) = (own.with_file_name(WINDOW), own.with_file_name("caller.pid"));
        assert!(tool("cmd.exe", &["/D", "/C", "copy", "/Y", own.to_str().unwrap(), window.to_str().unwrap()]));
        let id = format!("{:032x}", crate::journal::new_run());
        let name = format!("cleaner{}", &id[24..]);
        // SAFETY: nothing is passed.
        let random = unsafe { CoCreateGuid() }.unwrap().data1;
        let word = format!("Aa1!{random:08x}");
        let start = format!("\"{}\" elevate::system::tests::another_account --exact caller {id}", window.display());
        assert!(tool("net.exe", &["user", &name, &word, "/add"]), "an account for the test");
        // Without it Windows starts no task for an ordinary user.
        assert!(tool("net.exe", &["localgroup", "Performance Log Users", &name, "/add"]), "the right for tasks");
        let folder = own.parent().unwrap().to_str().unwrap();
        assert!(tool("icacls.exe", &[folder, "/grant", &format!("{name}:(OI)(CI)M")]), "his folder");
        let mut task = vec!["/Create", "/TN", &name, "/TR", &start, "/SC", "ONCE", "/ST", "00:00", "/F"];
        task.extend(["/RU", &name, "/RP", &word]);
        assert!(tool("schtasks.exe", &task) && tool("schtasks.exe", &["/Run", "/TN", &name]), "its program");
        let end = Instant::now() + PATIENCE;
        let caller = loop {
            match std::fs::read_to_string(&pid) {
                Ok(text) if !text.is_empty() => break text,
                _ if Instant::now() < end => {}
                _ => panic!("{}", said("schtasks.exe", &["/Query", "/TN", &name, "/V", "/FO", "LIST"]).stdout),
            }
            thread::sleep(Duration::from_millis(50));
        };
        let (_link, user) = accept(&[id, caller]).map_err(|why| why.en).unwrap();
        let his = of_the_user(Some(HANDLE(user.as_raw_handle()))).unwrap();
        let system = Path::new(r"C:\Windows\System32");
        assert!(his["USERPROFILE"].to_lowercase().contains(&name), "his folders");
        assert!(!has_rights(&user));
        assert_eq!(super::as_caller(&user, || may_delete_in(system)), Some(false));
        drop(_link);
        assert!(tool("schtasks.exe", &["/Delete", "/TN", &name, "/F"]) && tool("net.exe", &["user", &name, "/delete"]));
    }

    #[test]
    fn a_stranger_at_the_pipe_is_thrown_out() {
        let_administrators_see().unwrap();
        let name = format!("{PIPE}{:032x}", crate::journal::new_run());
        let pipe = create(&name).unwrap();
        assert!(create(&name).is_err(), "the name belongs to the first");
        // We are the client ourselves: our program, but not the process that was started.
        let own = open(std::process::id()).unwrap();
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
