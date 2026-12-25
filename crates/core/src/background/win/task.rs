//! Scheduled tasks, through the COM interface of the task scheduler.

use super::super::rules;
use super::autostart::is_host;
use super::key::wide;
use super::owner::Owner;
use super::process::Usage;
use super::{Com, Parts, program_of, unsure};
use crate::background::{Advice, Item, Kind, of_the_system};
use crate::context::is_elevated;
use crate::text::Text;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{
    AccessCheck, DuplicateToken, GENERIC_MAPPING, PRIVILEGE_SET, PSECURITY_DESCRIPTOR, SecurityIdentification,
    TOKEN_DUPLICATE, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::FILE_GENERIC_WRITE;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    IExecAction, IRegisteredTask, ITaskService, TASK_ACTION_EXEC, TASK_ACTION_TYPE, TASK_ENUM_HIDDEN,
    TASK_STATE_RUNNING, TaskScheduler,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface, PCWSTR, Result};

/// The tasks of Windows itself
const OF_WINDOWS: &str = r"\Microsoft\Windows\";
/// Owner, group and access list, all three are needed to check the rights.
const RIGHTS: i32 = 1 | 2 | 4;

/// A running task and the process it runs in.
pub(super) type Running = (String, u32);

/// Reports every task. First it says what runs, and gets back in `usage` what that uses.
pub(super) fn report(
    parts: &Parts,
    running: Sender<Vec<Running>>,
    usage: &OnceLock<HashMap<String, Usage>>,
    found: &(dyn Fn(Item) + Sync),
) {
    let _com = Com::start();
    let Ok(service) = connect() else { return };
    let _ = running.send(now_running(&service).unwrap_or_default());
    let mut folders = vec!["\\".to_owned()];
    let mut read = 0;
    while let Some(folder) = folders.get(read) {
        // One folder that may not be read does not hide the others.
        let below = below(&service, folder).unwrap_or_default();
        folders.extend(below);
        read += 1;
    }
    // The scheduler takes its time for every task, but answers several at once.
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let _com = Com::start();
                let Ok(service) = connect() else { return };
                let token = Token::own();
                while let Some(folder) = folders.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let _ = each_task(&service, folder, |task| {
                        if let Ok(item) = item(&task, token.as_ref(), usage, parts) {
                            found(item);
                        }
                    });
                }
            });
        }
    });
}

fn connect() -> Result<ITaskService> {
    // SAFETY: COM runs on this thread. Empty values mean this computer and this user.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        Ok(service)
    }
}

fn now_running(service: &ITaskService) -> Result<Vec<Running>> {
    // SAFETY: `service` is connected, the numbers go from 1 to `Count`.
    unsafe {
        let tasks = service.GetRunningTasks(TASK_ENUM_HIDDEN.0)?;
        let one = |index| {
            let task = tasks.get_Item(&VARIANT::from(index))?;
            Ok::<_, windows::core::Error>((task.Path()?.to_string(), task.EnginePID()?))
        };
        Ok((1..=tasks.Count()?).filter_map(|index| one(index).ok()).collect())
    }
}

/// The paths of the folders in a folder.
fn below(service: &ITaskService, folder: &str) -> Result<Vec<String>> {
    // SAFETY: `service` is connected, the numbers go from 1 to `Count`.
    unsafe {
        let folders = service.GetFolder(&BSTR::from(folder))?.GetFolders(0)?;
        let path = |index| Ok(folders.get_Item(&VARIANT::from(index))?.Path()?.to_string());
        (1..=folders.Count()?).map(path).collect()
    }
}

fn each_task(service: &ITaskService, folder: &str, mut found: impl FnMut(IRegisteredTask)) -> Result<()> {
    // SAFETY: as above.
    unsafe {
        let tasks = service.GetFolder(&BSTR::from(folder))?.GetTasks(TASK_ENUM_HIDDEN.0)?;
        for index in 1..=tasks.Count()? {
            found(tasks.get_Item(&VARIANT::from(index))?);
        }
    }
    Ok(())
}

fn item(
    task: &IRegisteredTask,
    token: Option<&Token>,
    usage: &OnceLock<HashMap<String, Usage>>,
    parts: &Parts,
) -> Result<Item> {
    // SAFETY: `task` is a task of the scheduler, valid during the calls.
    let (path, on, state) = unsafe { (task.Path()?.to_string(), task.Enabled()?.as_bool(), task.State()?) };
    // SAFETY: as above.
    let rights = unsafe { task.GetSecurityDescriptor(RIGHTS) }.map(|rights| rights.to_string()).unwrap_or_default();
    let admin = !token.is_some_and(|token| token.may_write(&rights));
    let closed = is_closed(&rights, admin || is_elevated());
    let in_windows = path.get(..OF_WINDOWS.len()).is_some_and(|start| start.eq_ignore_ascii_case(OF_WINDOWS));
    let name = path.rsplit('\\').next().unwrap_or(&path);
    let rule = rules::find(Kind::Task, &[&path, name]);

    // What a part of Windows runs is of no use to anybody here, and asking for it takes the longest.
    let plain = in_windows && closed && rule.is_some();
    let read = if plain { None } else { about(task).ok() };
    // Without a program it calls a part of Windows directly.
    let direct = matches!(read, Some((_, None)));
    let (description, program) = read.unwrap_or_default();
    let file = program.and_then(|line| program_of(&line, parts));
    let about = file.as_deref().map(|file| parts.files.about(file)).unwrap_or_default();
    let host = file.as_deref().is_some_and(is_host);
    let windows = file.as_deref().map_or(Some(direct), |file| parts.of_windows(file, &about));
    // Windows leaves some of its own tasks open to changes. Then what it runs has to be from Windows as well.
    let sure = closed || (is_closed(&rights, true) && windows == Some(true) && !host);

    let mut item = Item::new(Kind::Task, &path, Text::same(title(&path))).known(rule, || sure);
    (item.on, item.admin) = (on, admin);
    item.running = state == TASK_STATE_RUNNING;
    if item.running {
        let usage = usage.wait().get(&path).copied().unwrap_or_default();
        (item.cpu, item.memory) = (usage.cpu, usage.memory);
    }
    // Windows keeps some tasks beside its own folder.
    if rule.is_none() && sure && path.starts_with(r"\Microsoft\") && windows != Some(false) {
        item.advice = Advice::Keep;
        item.locked = Some(if windows.is_none() { unsure() } else { of_the_system() });
    }
    item.publisher = if plain { Some("Microsoft Corporation".to_owned()) } else { about.company.filter(|_| !host) };
    item.path = file;
    if item.what.is_none() {
        // Some descriptions are kept in a file of Windows: $(@%SystemRoot%\x.dll,-100)
        let text = description.trim();
        let kept = text.strip_prefix("$(").and_then(|text| text.strip_suffix(')'));
        let text = kept.map_or(Some(text.to_owned()), |kept| parts.resolved(kept));
        item.what = text.filter(|text| !text.is_empty()).map(Text::same);
    }
    Ok(item)
}

/// Some folders of Windows are open to everybody, and a name says nothing. Who made the task does, and whether others may
/// change it. `locked`: this user may not.
fn is_closed(rights: &str, locked: bool) -> bool {
    locked && Owner::of_rights(rights) != Owner::Other
}

/// Description, and the first program it starts.
fn about(task: &IRegisteredTask) -> Result<(String, Option<String>)> {
    // SAFETY: `task` is a task of the scheduler, every pointer is valid memory for its result.
    unsafe {
        let definition = task.Definition()?;
        let mut description = BSTR::new();
        definition.RegistrationInfo()?.Description(&mut description)?;
        let actions = definition.Actions()?;
        let mut count = 0;
        actions.Count(&mut count)?;
        for index in 1..=count {
            let action = actions.get_Item(index)?;
            let mut kind = TASK_ACTION_TYPE::default();
            action.Type(&mut kind)?;
            if kind == TASK_ACTION_EXEC {
                let mut program = BSTR::new();
                action.cast::<IExecAction>()?.Path(&mut program)?;
                let program = program.to_string();
                return Ok((description.to_string(), Some(format!("\"{}\"", program.trim().trim_matches('"')))));
            }
        }
        Ok((description.to_string(), None))
    }
}

/// The name of the task. Those of Windows are often called `Backup` or `Device`, so their folder stands in front.
fn title(path: &str) -> String {
    let mut parts = path.rsplit('\\');
    let name = tidy(parts.next().unwrap_or(path));
    let folder = parts.next().filter(|_| path.starts_with(OF_WINDOWS));
    match folder {
        Some(folder) if !name.to_lowercase().contains(&folder.to_lowercase()) => format!("{folder}: {name}"),
        _ => name.to_owned(),
    }
}

/// Names of tasks often end with a number that says nothing: `Update{0A1B…}`, `Report-S-1-5-21-…`.
fn tidy(name: &str) -> &str {
    let end = [name.find('{'), name.find("S-1-5-")].into_iter().flatten().min().unwrap_or(name.len());
    let short = name[..end].trim_end_matches([' ', '-', '_']);
    if short.is_empty() { name } else { short }
}

/// What this program may do, to compare with the rights of a task.
struct Token(HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: the handle comes from DuplicateToken and is closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Token {
    fn own() -> Option<Self> {
        let (mut own, mut copy) = (HANDLE::default(), HANDLE::default());
        // SAFETY: the pseudo handle of this process is always valid, the results are valid memory. The first handle is
        // closed right here. AccessCheck only takes a copy of this kind.
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut own).ok()?;
            let copied = DuplicateToken(own, SecurityIdentification, &mut copy);
            let _ = CloseHandle(own);
            copied.ok()?;
        }
        Some(Self(copy))
    }

    /// May this program change the task? `rights` is the text form of owner, group and access list.
    fn may_write(&self, rights: &str) -> bool {
        let rights = wide(rights);
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `rights` ends with zero, `descriptor` is valid memory for the result, 1 is the only version there is.
        let read = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(rights.as_ptr()), 1, &mut descriptor, None)
        };
        if read.is_err() {
            return false;
        }
        let mapping = GENERIC_MAPPING::default();
        let mut used = PRIVILEGE_SET::default();
        let mut size = size_of::<PRIVILEGE_SET>() as u32;
        let (mut granted, mut allowed) = (0, false.into());
        // SAFETY: the descriptor was just made, the token is open, all others are valid memory of the size that is
        // passed. The descriptor belongs to us and is given back once.
        let asked = unsafe {
            let write = FILE_GENERIC_WRITE.0;
            let asked = AccessCheck(
                descriptor,
                self.0,
                write,
                &mapping,
                Some(&mut used),
                &mut size,
                &mut granted,
                &mut allowed,
            );
            LocalFree(Some(HLOCAL(descriptor.0)));
            asked
        };
        asked.is_ok() && allowed.as_bool()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_at_the_end_of_a_name_go() {
        assert_eq!(tidy("AppUpdateTask{0A1B2C3D-0000}"), "AppUpdateTask");
        assert_eq!(tidy("App Reporting Task-S-1-5-21-1-2-3-1001"), "App Reporting Task");
        assert_eq!(tidy("{0A1B2C3D-0000}"), "{0A1B2C3D-0000}");
        assert_eq!(tidy("Backup"), "Backup");
        assert_eq!(title(r"\Maker\Update{0A1B2C3D-0000}"), "Update");
        assert_eq!(title(r"\Microsoft\Windows\CloudRestore\Backup"), "CloudRestore: Backup");
        assert_eq!(title(r"\Microsoft\Windows\BitLocker\BitLocker Encrypt All Drives"), "BitLocker Encrypt All Drives");
    }

    #[test]
    fn rights_are_read_as_windows_does() {
        let token = Token::own().expect("the own rights");
        assert!(token.may_write("O:SYG:SYD:(A;;FA;;;WD)"), "everyone");
        assert!(!token.may_write("O:SYG:SYD:(A;;FA;;;SY)(A;;FR;;;WD)"), "only the system");
        assert!(!token.may_write("nonsense"));

        let made_by_a_user = "O:S-1-5-21-1-2-3-1001G:BAD:(A;;FA;;;BA)";
        assert!(!is_closed(made_by_a_user, true), "whatever it is called and wherever it lies");
        assert!(is_closed("O:BAG:SYD:(A;;FR;;;WD)", true) && !is_closed("O:BAG:SYD:(A;;FA;;;WD)", false));
        assert!(!is_closed("", true), "nothing known");
    }
}
