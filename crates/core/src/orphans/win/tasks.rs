//! Scheduled tasks whose program is missing.

use super::{Computer, Hit, System};
use crate::finding::Change;
use crate::orphans::command::missing_file;
use crate::sweep::rights;
use crate::sweep::tasks::Com;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    IExecAction, IRegisteredTask, ITaskFolder, ITaskService, TASK_ACTION_EXEC, TASK_ACTION_TYPE, TASK_ENUM_HIDDEN,
    TASK_LOGON_INTERACTIVE_TOKEN_OR_PASSWORD, TASK_LOGON_PASSWORD, TASK_LOGON_TYPE, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface, Result};

/// Without administrator rights Windows only shows the tasks this user may see. That is fine, they are just fewer.
pub fn find(computer: &Computer) -> Vec<Hit> {
    let _com = Com::start();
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
    let own = rights::sid_of(&user.to_string()).is_some_and(|sid| sid == rights::account());
    let probe = System { computer, admin: !own };
    let mut missing = Vec::new();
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
        let Some(gone) = missing_file(&program.to_string(), &probe) else { return Ok(None) };
        missing.extend(gone);
    }
    Ok((!missing.is_empty()).then(|| Hit::new(&path, missing, Change::TaskGone { path: path.clone() }, true)))
}

/// Puts a task there that runs `program`, for the system tests.
#[cfg(test)]
pub fn plant(path: &str, program: &str) {
    let xml = format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task"><Principals><Principal id="A"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals><Actions Context="A"><Exec><Command>{program}</Command></Exec></Actions></Task>"#
    );
    crate::sweep::tasks::plant(path, &serde_json::json!({ "xml": xml, "rights": "" }).to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Only reads. Every Windows has tasks, but those below \Microsoft are never asked about.
    #[test]
    fn the_tasks_of_windows_are_left_out() {
        let _com = Com::start();
        let mut paths = Vec::new();
        // SAFETY: `task` is a task of the scheduler.
        tasks(&mut |task| paths.extend(unsafe { task.Path() }.map(|path| path.to_string()))).unwrap();
        assert!(paths.iter().all(|path| !path.to_lowercase().starts_with(r"\microsoft\")), "{paths:?}");
    }
}
