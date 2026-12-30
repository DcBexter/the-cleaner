//! The way on Windows. This side makes a named pipe with a random name that only this user and administrators may open,
//! then Windows asks the user and starts the helper, which connects. Both sides look up the process at the other end
//! and which program it is. The helper only identifies itself, so this side cannot act with its rights.
//!
//! The helper takes the folders of the user from the token of the process that asked. Its own environment would come
//! from the registry of whoever said yes, where every program of that user can write.

use super::{Link, failed, lost, no_rights};
use crate::context;
use crate::places::{self, User};
use crate::run::{self, RunError};
use crate::sweep::rights::{self, Local, descriptor, io_error};
use crate::text::{Text, t};
use std::ffi::{OsStr, OsString};
use std::io::{self, BufReader, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_CANCELLED, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
    WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SetKernelObjectSecurity, TOKEN_ACCESS_MASK,
    TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY, TOKEN_READ_CONTROL, TOKEN_WRITE_DAC,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::Com::CoCreateGuid;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_USERS, KEY_READ, RegCloseKey, RegOpenKeyExW, RegOverridePredefKey,
};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessId, INFINITE, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForMultipleObjects,
    WaitForSingleObject,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, PWSTR};

const PIPE: &str = r"\\.\pipe\the-cleaner-";
const BUFFER: usize = 64 * 1024;
/// After the yes of the user the helper connects at once. A virus scanner may look at it before.
const PATIENCE: Duration = Duration::from_secs(60);
/// What the helper may do with the token of the process that asked: read it, and ask Windows where his folders are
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
    let id = random().map_err(failed)?;
    let pipe = create(&format!("{PIPE}{id}")).map_err(failed)?;
    let helper = match start(&format!("helper {id} {}", std::process::id())) {
        Ok(helper) => helper,
        Err(RunError::Spawn(e)) if e.raw_os_error() == Some(ERROR_CANCELLED.0 as i32) => return Ok(None),
        Err(e) => return Err(Text::same(e.to_string())),
    };
    let end = Instant::now() + PATIENCE;
    let silent = || {
        t(
            "Der Teil mit den Adminrechten hat sich nicht gemeldet. Versuchen Sie es noch einmal",
            "The part with the administrator rights did not answer. Try again",
        )
    };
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

/// The end of a name with 122 random bits. FILE_FLAG_FIRST_PIPE_INSTANCE fails if someone guessed them anyway.
fn random() -> io::Result<String> {
    // SAFETY: nothing is passed.
    Ok(format!("{:032x}", unsafe { CoCreateGuid() }.map_err(io_error)?.to_u128()))
}

fn link(pipe: Arc<Pipe>) -> Link {
    // As much as the pipe holds: a whole drive comes through here, see `read`.
    let reader = BufReader::with_capacity(BUFFER, Half(Arc::clone(&pipe)));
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
    let user = token_of(HANDLE(process.as_raw_handle())).map_err(failed)?;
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

/// Whose registry is `HKCU` while the helper searches? Set by [`act_for`].
static CALLER: OnceLock<String> = OnceLock::new();

/// In the helper `HKCU` belongs to whoever said yes, which may be another account than the one that asked. Its rules
/// would not be found again, and entries of somebody who never saw them would. So for the search it is the one of the
/// caller. Only for the search: what is done afterwards never touches `HKCU`.
pub(super) fn as_the_caller_sees_it<T>(search: impl FnOnce() -> T) -> T {
    // ponytail: HKCR still shows the classes of whoever said yes above those of the computer. Eight entries of winapp2
    // ask there, all for programs that are installed for everybody.
    let theirs = CALLER.get().is_some_and(|account| use_registry_of(Some(account)).is_ok());
    let found = search();
    if theirs {
        // A failure leaves the registry of the caller, and nothing below reads that one.
        let _ = use_registry_of(None);
    }
    found
}

/// From now on `HKCU` is the registry of this account in the whole process, or its own again.
fn use_registry_of(account: Option<&str>) -> io::Result<()> {
    let mut theirs = None;
    if let Some(account) = account {
        let mut key = HKEY::default();
        // SAFETY: the name ends with zero and lives through the call, `key` is valid memory for the result.
        unsafe { RegOpenKeyExW(HKEY_USERS, &HSTRING::from(account), None, KEY_READ, &mut key) }
            .ok()
            .map_err(io_error)?;
        theirs = Some(key);
    }
    // SAFETY: the key is open, or missing to go back.
    let done = unsafe { RegOverridePredefKey(HKEY_CURRENT_USER, theirs) }.ok().map_err(io_error);
    if let Some(key) = theirs {
        // SAFETY: opened above and closed only here. Windows keeps a handle of its own.
        let _ = unsafe { RegCloseKey(key) };
    }
    done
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
    if !same(&program, &own) {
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

fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Searches with the folders of the caller. The process itself, and with it what we start, gets an environment that
/// comes from the system alone.
pub(super) fn act_for(caller: User) -> Result<(), Text> {
    if !context::is_elevated() {
        return Err(t("Der Helfer braucht Adminrechte", "The helper needs administrator rights"));
    }
    only_the_system().map_err(failed)?;
    let temp = temp()?;
    ["TEMP", "TMP"].iter().for_each(|name| set(name, &temp));
    std::env::set_current_dir(windows_folder().map_err(failed)?).map_err(failed)?;
    let account = rights::account_of(HANDLE(caller.as_raw_handle()));
    let _ = CALLER.set(account.ok_or_else(|| t("Unklar, wer fragt", "Unclear who is asking"))?);
    places::work_for(caller);
    Ok(())
}

/// Sets a variable of this process.
fn set(name: &str, value: impl AsRef<OsStr>) {
    // SAFETY: on Windows the environment may be changed at any time, the system guards it.
    unsafe { std::env::set_var(name, value) };
}

/// Empties the environment, and fills it with what the system says: about itself, and about whoever runs the helper.
fn only_the_system() -> io::Result<()> {
    for (name, _) in std::env::vars_os() {
        // "=C:" is the folder of a drive, no variable
        if !name.to_string_lossy().starts_with('=') {
            // SAFETY: as in `set`.
            unsafe { std::env::remove_var(name) };
        }
    }
    folders_from_the_system()?;
    let windows = windows_folder()?;
    let (windows, system) = (windows.display(), windows.join("System32"));
    let system = system.display();
    set("COMSPEC", format!(r"{system}\cmd.exe"));
    set("PATH", format!(r"{system};{windows};{system}\Wbem;{system}\WindowsPowerShell\v1.0"));
    set("PATHEXT", ".COM;.EXE;.BAT;.CMD");
    set("OS", "Windows_NT");
    for name in ["USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
        set(name, places::from_system(name).ok_or(io::ErrorKind::NotFound)?);
    }
    Ok(())
}

fn windows_folder() -> io::Result<PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: `buf` is passed with its length.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    let windows = buf.get(..len).filter(|text| !text.is_empty()).ok_or_else(io::Error::last_os_error)?;
    Ok(OsString::from_wide(windows).into())
}

/// The variables that name folders of the computer.
fn folders_from_the_system() -> io::Result<()> {
    // Windows puts the paths of all other folders together with these three, takes them from the environment of the
    // process, and keeps the first answer until the process ends. Every program of the user can preset them, so they
    // are set before the first question.
    let windows = windows_folder()?;
    set("SYSTEMDRIVE", windows.components().next().ok_or(io::ErrorKind::NotFound)?.as_os_str());
    set("SYSTEMROOT", &windows);
    set("WINDIR", windows);
    for name in [
        "PUBLIC",
        "PROGRAMDATA",
        "ALLUSERSPROFILE",
        "PROGRAMFILES",
        "PROGRAMW6432",
        "PROGRAMFILES(X86)",
        "COMMONPROGRAMFILES",
        "COMMONPROGRAMW6432",
        "COMMONPROGRAMFILES(X86)",
    ] {
        match places::from_system(name) {
            Some(folder) => set(name, folder),
            // Not everything is on every computer, and then no program may make it up.
            // SAFETY: as in `set`.
            None => unsafe { std::env::remove_var(name) },
        }
    }
    Ok(())
}

/// For a process that has administrator rights without being the helper: the folders of the computer come from the
/// system, not from the environment. The rest of it stays.
pub(super) fn know_the_system() {
    let _ = folders_from_the_system();
}

/// The temp folder for the helper and what it starts. DISM and uninstallers go on with files they put there, so nobody
/// else may put any there: in the one of the user every program could, in `C:\Windows\Temp` every user.
fn temp() -> Result<PathBuf, Text> {
    let of_windows = windows_folder().map_err(failed)?.join("SystemTemp");
    if rights::only_admins(&of_windows).unwrap_or(false) {
        return Ok(of_windows);
    }
    let data = places::from_system("PROGRAMDATA").ok_or_else(|| failed(io::ErrorKind::NotFound.into()))?;
    let ours = data.join("The Cleaner");
    closed_folder(&ours, true)?;
    let temp = ours.join("temp");
    closed_folder(&temp, false)?;
    Ok(temp)
}

/// Creates a folder only administrators can write to. One that is there already and open to others is refused: whoever
/// made it may have put something in.
fn closed_folder(folder: &Path, readable: bool) -> Result<(), Text> {
    rights::admin_folder(folder, readable).map_err(failed)?;
    if rights::only_admins(folder).map_err(failed)? {
        return Ok(());
    }
    let folder = folder.display();
    Err(t(
        &format!(
            "Der Ordner {folder} gehört nicht den Administratoren allein. Löschen Sie ihn und versuchen Sie es noch einmal"
        ),
        &format!("The folder {folder} does not belong to the administrators alone. Delete it and try again"),
    ))
}

fn path_of(process: HANDLE) -> io::Result<PathBuf> {
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is valid memory of the length that is passed.
    unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }
        .map_err(io_error)?;
    Ok(OsString::from_wide(&buf[..len as usize]).into())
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
            BUFFER as u32,
            BUFFER as u32,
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

#[cfg(test)]
mod tests {
    use super::super::{Job, Reading, ask, greet, receive, say, serve, switch_to, work};
    use super::*;
    use crate::background::{self, Kind};
    use crate::context::Context;
    use crate::run::{Limits, run};
    use crate::sweep::registry;
    use rust_bausteine::space::scan::{self, Found};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::thread;
    use windows::Win32::UI::Shell::CreateProfile;

    /// Set in a copy of this program that runs one test as the helper
    const HELPER: &str = "CLEANER_TEST_HELPER";

    /// One of the tools in `System32`
    fn tool(name: &str, args: &[&str]) -> run::Output {
        let limits = Limits { timeout: Duration::from_secs(60), max_output: 10_000 };
        let tool = windows_folder().unwrap().join("System32").join(name);
        run(&tool, args, limits, &AtomicBool::new(false)).unwrap()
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
            if std::env::var_os(HELPER).is_some() {
                only_the_system().unwrap();
            } else {
                know_the_system();
            }
            let vars = ["SYSTEMDRIVE", "PROGRAMDATA", "PUBLIC", "WINDIR"].map(|name| std::env::var(name).unwrap());
            assert!(vars.iter().all(|value| !value.starts_with(EVIL)), "{vars:?}");
            assert_eq!(places::from_system("PROGRAMDATA").unwrap(), Path::new(&vars[1]));
            println!("{RIGHT}");
            return;
        }
        let test = "elevate::system::tests::the_folders_do_not_come_from_a_preset_environment";
        let preset = [("SYSTEMDRIVE", EVIL), ("ProgramData", EVIL)];
        assert!(again(&preset, test).contains(RIGHT));
        assert!(again(&[preset[0], preset[1], (HELPER, "1")], test).contains(RIGHT));
    }

    #[test]
    fn nobody_else_can_put_something_into_the_temp_folder() {
        let shared = windows_folder().unwrap().join("Temp");
        assert!(!rights::only_admins(&shared).unwrap_or(false), "open to every user");
        // Where Windows has none of its own, one is made, and that only with administrator rights.
        if context::is_elevated() || rights::only_admins(Path::new(r"C:\Windows\SystemTemp")).unwrap_or(false) {
            assert!(rights::only_admins(&temp().unwrap()).unwrap());
        }
    }

    /// The folder for history and backups, on the runners of GitHub: ours is closed, one that others can write to is
    /// refused.
    #[test]
    fn system_a_folder_open_to_others_is_refused() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let data = places::from_system("PROGRAMDATA").unwrap();
        let ours = data.join(format!("The Cleaner Test {}", crate::journal::new_run()));
        closed_folder(&ours, true).unwrap();
        closed_folder(&ours, true).unwrap();
        assert!(tool("icacls.exe", &[ours.to_str().unwrap(), "/grant", "*S-1-5-32-545:(OI)(CI)M"]).success());
        assert!(closed_folder(&ours, true).is_err_and(|why| why.en.contains("Delete it")));
    }

    /// `HKCU` in the search is the registry of whoever asked. Here that is the account every service starts with, in a
    /// process of its own, because it holds for the whole of it.
    #[test]
    fn the_search_sees_the_registry_of_the_caller() {
        const RIGHT: &str = "his registry and then ours";
        if let Ok(key) = std::env::var(HELPER) {
            let is_there = || registry::is_reachable(&format!(r"HKCU\Software\{key}")).unwrap();
            assert!(is_there());
            assert!(as_the_caller_sees_it(is_there), "nobody asked, so it stays the own one");
            CALLER.set(".DEFAULT".into()).unwrap();
            assert!(!as_the_caller_sees_it(is_there));
            assert!(is_there(), "only for the search");
            println!("{RIGHT}");
            return;
        }
        let key = format!("The_Cleaner_Test_{}", crate::journal::new_run());
        let full = format!(r"HKCU\Software\{key}");
        assert!(tool("reg.exe", &["add", &full, "/f"]).success());
        let said = again(&[(HELPER, &key)], "elevate::system::tests::the_search_sees_the_registry_of_the_caller");
        assert!(tool("reg.exe", &["delete", &full, "/f"]).success());
        assert!(said.contains(RIGHT));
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
            let _ = serve(link, || act_for(caller), work);
            return;
        }
        let id = rights::account_of(HANDLE(caller.as_raw_handle())).unwrap();
        let check = |job, progress: &Progress| {
            let Job::Undo { run } = job else { panic!("another job") };
            progress.advance(run, 1);
            while !progress.cancelled() {
                std::thread::sleep(Duration::from_millis(5));
            }
            Report { run, done: vec![Done { id: id.clone(), bytes: 7, in_bin: 0, count: 1 }], open: Vec::new() }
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
        assert!(report.done[0].id == rights::account(), "the token of the user");
    }

    /// More than the pipe holds goes through it, and reading comes to its end.
    #[test]
    fn a_folder_comes_from_another_process() {
        if context::is_elevated() {
            return; // the test below does more
        }
        let link = call_with(&own_path().unwrap(), &|args| start(args, "open")).unwrap().expect("a connection");
        let dir = rights::test_dir();
        assert_eq!(read_through(link, dir.path(), &["a", "b"]).tree.denied(), 0);
    }

    /// What every one of these folders has in it, read by the helper at the other end.
    fn read_through(link: Link, dir: &Path, folders: &[&str]) -> Found {
        for folder in folders {
            std::fs::create_dir(dir.join(folder)).unwrap();
            for at in 0..2000 {
                crate::journal::write_fixture(&dir.join(folder).join(format!("{at:0>60}.txt")), "x");
            }
        }
        let mut link = greet(link).unwrap().unwrap();
        let dir = scan::tidy(dir.to_str().unwrap());
        say(&mut *link.writer, &Job::Read { path: dir.into(), german: false }).unwrap();
        let found = receive(&mut link, &Reading::default()).unwrap().unwrap();
        assert_eq!(found.tree.node(found.tree.root).files as usize, folders.len() * 2000);
        assert_eq!(found.admin, context::is_elevated());
        found
    }

    /// With administrator rights: the helper sees into a folder that nobody may open, and only as long as it reads.
    #[test]
    fn system_the_helper_reads_what_is_locked() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let link = call_with(&own_path().unwrap(), &|args| start(args, "runas")).unwrap().expect("a yes");
        let dir = rights::test_dir();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        crate::journal::write_fixture(&locked.join("x"), "x");
        assert!(tool("icacls.exe", &[locked.to_str().unwrap(), "/inheritance:r"]).success());
        let mut link = greet(link).unwrap().unwrap();
        let path = scan::tidy(dir.path().to_str().unwrap());
        say(&mut *link.writer, &Job::Read { path: path.into(), german: false }).unwrap();
        let found = receive(&mut link, &Reading::default()).unwrap().unwrap();
        assert!(tool("icacls.exe", &[locked.to_str().unwrap(), "/reset"]).success());
        assert_eq!((found.tree.node(found.tree.root).files, found.tree.denied(), found.admin), (1, 0, true));
    }

    /// With administrator rights and the question of Windows, which the runners of GitHub answer by themselves.
    #[test]
    fn system_the_helper_works_with_administrator_rights() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let _alone = crate::journal::REAL.write();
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

        let log = places::from_system("PROGRAMDATA").unwrap().join(r"The Cleaner\history\history.jsonl");
        assert!(log.is_file(), "the history of the administrators");
        let link = call_with(&own_path().unwrap(), &|args| start(args, "runas")).unwrap().expect("a yes");
        let report = ask(link, &Job::Clear, &progress).unwrap().expect("a report");
        assert!(report.open.is_empty() && !log.exists(), "{report:?}");
    }

    /// A task that only administrators may change. There has to be a list to switch something in: before the area
    /// hintergrund (the-cleaner#12) is there, `background::list` is empty and this test proves nothing.
    #[test]
    fn system_the_helper_switches_a_task_off() {
        let listed = AtomicBool::new(false);
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_some() {
            background::list(&Context::new(), &|item| _ = listed.fetch_or(item.kind == Kind::Task, Relaxed));
        }
        if !listed.into_inner() {
            return;
        }
        let _shared = crate::journal::REAL.read();
        let name = format!("The Cleaner Test helper {}", crate::journal::new_run());
        let mut task = vec!["/Create", "/TN", &name, "/TR", "cmd.exe /c exit", "/SC", "ONCE", "/ST", "00:00", "/F"];
        task.extend(["/RU", "SYSTEM"]);
        assert!(tool("schtasks.exe", &task).success());
        let ids = vec![switch_to(&format!(r"background:task:\{name}"), false)];
        let link = call_with(&own_path().unwrap(), &|args| start(args, "runas")).unwrap().expect("a yes");
        let job = Job::Sweep { ids: ids.clone(), stamps: BTreeMap::new(), wanted: Wanted::all(), log: false };
        let report = ask(link, &job, &Progress::new()).unwrap().expect("a report");
        let state = tool("schtasks.exe", &["/Query", "/TN", &name, "/XML"]).stdout;
        assert!(tool("schtasks.exe", &["/Delete", "/TN", &name, "/F"]).success());
        assert!(report.open.is_empty() && report.done.iter().map(|done| &done.id).eq(&ids), "{report:?}");
        assert!(state.contains("<Enabled>false</Enabled>"), "{state}");
    }

    /// Plays the window of an ordinary user, when the test below starts it as one. It does nothing otherwise.
    #[test]
    fn another_account() {
        let Some(id) = std::env::args().skip_while(|arg| arg != "caller").nth(1) else { return };
        let pipe = create(&format!("{PIPE}{id}")).unwrap();
        // An entry for a program that is gone, in his own registry
        let gone = r"C:\Cleaner Test Gone\app.exe";
        assert!(tool("reg.exe", &["add", &format!(r"HKCU\{RUN}"), "/v", "CleanerTest", "/d", gone, "/f"]).success());
        let tell = |word: &str| crate::journal::write_fixture(&own_path().unwrap().with_file_name("caller.txt"), word);
        tell(&std::process::id().to_string());
        pipe.connect(&open(std::process::id()).unwrap(), Instant::now() + PATIENCE).unwrap();
        // Until the other side is done
        let _ = link(Arc::new(pipe)).reader.read(&mut [0]);
        if tool("reg.exe", &["query", &format!(r"HKCU\{RUN}"), "/v", "CleanerTest"]).success() {
            tell(KEPT);
        }
    }

    const KEPT: &str = "still there";
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    /// Somebody without administrator rights asked, and an administrator typed in his password: the helper belongs to
    /// another account than the window. Here with an account made for it, on the runners of GitHub.
    #[test]
    fn system_the_helper_of_another_account_works_for_the_one_who_asked() {
        const RIGHT: &str = "it worked for him";
        if let Ok(words) = std::env::var(HELPER) {
            // The helper: `act_for` holds for a whole process, so this is one of its own.
            let mut words: Vec<String> = words.split(':').map(str::to_owned).collect();
            let name = words.pop().unwrap();
            let (_link, caller) = accept(&words).map_err(|why| why.en).unwrap();
            act_for(caller).map_err(|why| why.en).unwrap();
            let folder = places::var("LOCALAPPDATA").unwrap().to_string_lossy().to_lowercase();
            assert!(folder.contains(&name), "his folders");
            let ids = vec!["orphan:autostart".to_owned()];
            let job = Job::Sweep { ids, stamps: BTreeMap::new(), wanted: Wanted::all(), log: false };
            let report = work(job, &Progress::new());
            // Found in his registry, and left to him.
            assert!(report.done.is_empty() && report.open.len() == 1);
            assert_eq!(
                report.open[0].why.en,
                "The Cleaner changes entries of the user only without administrator rights"
            );
            println!("{RIGHT}");
            return;
        }
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let done = |name: &str, args: &[&str]| tool(name, args).success();
        let own = own_path().unwrap();
        let told = own.with_file_name("caller.txt");
        let id = random().unwrap();
        let name = format!("cleaner{}", &id[24..]);
        let word = format!("Aa1!{}", &random().unwrap()[..8]);
        let start = format!("\"{}\" elevate::system::tests::another_account --exact caller {id}", own.display());
        assert!(done("net.exe", &["user", &name, &word, "/add"]), "an account for the test");
        // His profile comes first. When the scheduler has to make it for his program, and somebody asks at that moment what
        // runs, as the list of the background does, its service stands still until the next restart.
        let sid = rights::sid_of(&name).unwrap();
        // SAFETY: both texts live through the call, the buffer is passed with its length.
        unsafe { CreateProfile(&HSTRING::from(sid), &HSTRING::from(&name), &mut [0; 260]) }.unwrap();
        // Without it Windows starts no task for an ordinary user.
        assert!(done("net.exe", &["localgroup", "Performance Log Users", &name, "/add"]), "the right for tasks");
        let folder = own.parent().unwrap().to_str().unwrap();
        assert!(done("icacls.exe", &[folder, "/grant", &format!("{name}:(OI)(CI)M")]), "his folder");
        let mut task = vec!["/Create", "/TN", &name, "/TR", &start, "/SC", "ONCE", "/ST", "00:00", "/F"];
        task.extend(["/RU", &name, "/RP", &word]);
        assert!(done("schtasks.exe", &task) && done("schtasks.exe", &["/Run", "/TN", &name]), "its program");
        let hear = |right: &dyn Fn(&str) -> bool| {
            let end = Instant::now() + PATIENCE;
            loop {
                match std::fs::read_to_string(&told) {
                    Ok(text) if right(&text) => break text,
                    _ if Instant::now() < end => thread::sleep(Duration::from_millis(50)),
                    _ => panic!("{}", tool("schtasks.exe", &["/Query", "/TN", &name, "/V", "/FO", "LIST"]).stdout),
                }
            }
        };
        let caller = hear(&|text| text.parse::<u32>().is_ok());
        let test = "elevate::system::tests::system_the_helper_of_another_account_works_for_the_one_who_asked";
        assert!(again(&[(HELPER, &format!("{id}:{caller}:{name}"))], test).contains(RIGHT));
        hear(&|text| text == KEPT);
        assert!(done("schtasks.exe", &["/Delete", "/TN", &name, "/F"]) && done("net.exe", &["user", &name, "/delete"]));
    }

    #[test]
    fn a_stranger_at_the_pipe_is_thrown_out() {
        let_administrators_see().unwrap();
        let name = format!("{PIPE}{}", random().unwrap());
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
        let name = random().unwrap();
        let _pipe = create(&format!("{PIPE}{name}")).unwrap();
        assert!(connect(&words(&[&name, "4"])).is_err());

        let own = Path::new(r"C:\Programs\The Cleaner\the-cleaner.exe");
        assert!(same(Path::new(r"c:\programs\the cleaner\The-Cleaner.exe"), own));
        assert!(!same(Path::new(r"C:\Users\me\the-cleaner.exe"), own));
    }
}
