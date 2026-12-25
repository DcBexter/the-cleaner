//! Scheduled tasks whose program is missing.

use super::{Com, Computer, Hit, System};
use crate::finding::Change;
use crate::orphans::command::missing_path;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    IExecAction, IRegisteredTask, ITaskFolder, ITaskService, TASK_ACTION_EXEC, TASK_ACTION_TYPE, TASK_ENUM_HIDDEN,
    TASK_LOGON_INTERACTIVE_TOKEN_OR_PASSWORD, TASK_LOGON_PASSWORD, TASK_LOGON_TYPE, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface, Result};

/// Without administrator rights Windows only shows the tasks this user may see. That is fine, they are just fewer.
pub fn find(computer: &Computer) -> Vec<Hit> {
    let _com = Com::start(COINIT_MULTITHREADED);
    let mut hits = Vec::new();
    let _ = tasks(&mut |task| {
        if let Ok(Some(hit)) = check(task, computer) {
            hits.push(hit);
        }
    });
    hits
}

fn tasks(each: &mut dyn FnMut(&IRegisteredTask)) -> Result<()> {
    // SAFETY: COM runs on this thread. Empty values mean this computer and this user.
    let root = unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from("\\"))?
    };
    walk(&root, each)
}

fn walk(folder: &ITaskFolder, each: &mut dyn FnMut(&IRegisteredTask)) -> Result<()> {
    // SAFETY: `folder` is connected, and the numbers stay below the count.
    unsafe {
        let tasks = folder.GetTasks(TASK_ENUM_HIDDEN.0)?;
        for index in 1..=tasks.Count()? {
            // One that may not be read does not hide the others.
            if let Ok(task) = tasks.get_Item(&VARIANT::from(index)) {
                each(&task);
            }
        }
        let below = folder.GetFolders(0)?;
        for index in 1..=below.Count()? {
            // Everything below \Microsoft belongs to Windows and Office, which put it right themselves.
            if let Ok(next) = below.get_Item(&VARIANT::from(index))
                && !next.Path()?.to_string().eq_ignore_ascii_case(r"\Microsoft")
            {
                let _ = walk(&next, each);
            }
        }
    }
    Ok(())
}

/// The task when none of its programs is there.
fn check(task: &IRegisteredTask, computer: &Computer) -> Result<Option<Hit>> {
    let (mut logon, mut user) = (TASK_LOGON_TYPE::default(), BSTR::new());
    // SAFETY: `task` is a task of the scheduler; every pointer is valid memory for its result.
    let (path, actions) = unsafe {
        let definition = task.Definition()?;
        let principal = definition.Principal()?;
        principal.LogonType(&mut logon)?;
        principal.UserId(&mut user)?;
        (task.Path()?.to_string(), definition.Actions()?)
    };
    // Windows keeps the password and gives it to nobody. Such a task could not come back.
    if [TASK_LOGON_PASSWORD, TASK_LOGON_INTERACTIVE_TOKEN_OR_PASSWORD].contains(&logon) {
        return Ok(None);
    }
    // The variables of this user only hold for tasks that run as this user.
    let own = is_own(&user.to_string(), computer);
    let probe = System { computer, admin: !own };
    let mut first = None;
    let mut count = 0;
    // SAFETY: as above.
    unsafe { actions.Count(&mut count)? };
    for index in 1..=count {
        let (mut kind, mut program) = (TASK_ACTION_TYPE::default(), BSTR::new());
        // SAFETY: as above.
        unsafe {
            let action = actions.get_Item(index)?;
            action.Type(&mut kind)?;
            if kind != TASK_ACTION_EXEC {
                return Ok(None);
            }
            action.cast::<IExecAction>()?.Path(&mut program)?;
        }
        let Some(program) = missing_path(&program.to_string(), &probe) else { return Ok(None) };
        first.get_or_insert(program);
    }
    Ok(first.map(|program| Hit::new(&path, &program, Change::TaskGone { path: path.clone() }, true)))
}

/// Is that this user? `COMPUTER\name` or only the name, as the scheduler writes it.
fn is_own(user: &str, computer: &Computer) -> bool {
    let name = user.rsplit('\\').next().unwrap_or(user);
    !name.is_empty() && computer.cx.var("USERNAME").is_some_and(|own| own.eq_ignore_ascii_case(name))
}

/// Puts a task there that runs `program`, for the system tests.
#[cfg(test)]
pub fn plant(path: &str, program: &str) {
    use windows::Win32::System::TaskScheduler::{TASK_CREATE_OR_UPDATE, TASK_LOGON_SERVICE_ACCOUNT};
    let xml = format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task"><Actions><Exec><Command>{program}</Command></Exec></Actions></Task>"#
    );
    let _com = Com::start(COINIT_MULTITHREADED);
    let none = VARIANT::default();
    // SAFETY: COM runs on this thread, all values live during the calls.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).unwrap();
        service.Connect(&none, &none, &none, &none).unwrap();
        let root = service.GetFolder(&BSTR::from("\\")).unwrap();
        let system = VARIANT::from(BSTR::from("SYSTEM"));
        let (path, xml) = (BSTR::from(path), BSTR::from(xml));
        let account = TASK_LOGON_SERVICE_ACCOUNT;
        root.RegisterTask(&path, &xml, TASK_CREATE_OR_UPDATE.0, &system, &none, account, &none).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;

    /// Only reads. Every Windows has tasks, but those below \Microsoft are never asked about.
    #[test]
    fn the_tasks_of_windows_are_left_out() {
        let _com = Com::start(COINIT_MULTITHREADED);
        let mut paths = Vec::new();
        // SAFETY: `task` is a task of the scheduler.
        tasks(&mut |task| paths.extend(unsafe { task.Path() }.map(|path| path.to_string()))).unwrap();
        assert!(paths.iter().all(|path| !path.to_lowercase().starts_with(r"\microsoft\")), "{paths:?}");
    }

    #[test]
    fn a_user_is_known_with_and_without_the_computer() {
        let cx = Context::fake(&[("USERNAME", "anna")], &[]);
        let computer = Computer::of(&cx);
        assert!(is_own("Anna", &computer) && is_own(r"PC\anna", &computer));
        assert!(!is_own("SYSTEM", &computer) && !is_own("", &computer));
    }
}
