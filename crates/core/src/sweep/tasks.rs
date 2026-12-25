//! Scheduled tasks of Windows, through the COM interface of the task scheduler.

#[cfg(not(windows))]
pub(super) use none::{definition, is_on, may_switch, remove, restore, switch};
#[cfg(windows)]
pub(super) use win::{definition, is_on, may_switch, remove, restore, switch};

/// COM, for everybody who needs it.
#[cfg(windows)]
pub(crate) use win::{Com, com, connect};

/// Puts a task there, for the system tests of others. `definition` as [`definition`] gives it out.
#[cfg(all(test, windows))]
pub(crate) fn plant(path: &str, definition: &str) {
    win::restore(path, definition).expect("a task");
}

/// Tasks of Windows itself that may be switched off: they only collect and send. Everything else below
/// `\Microsoft\Windows\` stays. `*` as in [`crate::finding::wildcard`].
#[cfg(any(windows, test))]
const OPTIONAL: &[&str] = &[
    r"\Microsoft\Windows\Application Experience\*",
    r"\Microsoft\Windows\Customer Experience Improvement Program\*",
    r"\Microsoft\Windows\Autochk\Proxy",
    r"\Microsoft\Windows\DiskDiagnostic\Microsoft-Windows-DiskDiagnosticDataCollector",
    r"\Microsoft\Windows\Feedback\Siuf\*",
    r"\Microsoft\Windows\Flighting\FeatureConfig\BootstrapUsageDataReporting",
    r"\Microsoft\Windows\Flighting\FeatureConfig\UsageData*",
    r"\Microsoft\Windows\PerformanceTrace\ShowFeedbackToast",
    r"\Microsoft\Windows\Sustainability\SustainabilityTelemetry",
    r"\Microsoft\Windows\Windows Error Reporting\QueueReporting",
    r"\Microsoft\Windows\Power Efficiency Diagnostics\AnalyzeSystem",
    r"\Microsoft\Windows\Maintenance\WinSAT",
    r"\Microsoft\Windows\Maps\*",
    r"\Microsoft\Windows\RetailDemo\*",
    r"\Microsoft\Windows\WindowsUpdate\Automatic App Update",
];

/// May this task be switched or, with `remove`, be deleted?
#[cfg(any(windows, test))]
pub(super) fn may(path: &str, remove: bool) -> bool {
    use crate::finding::wildcard;
    let whole = path.starts_with('\\') && path.len() > 1 && !path.contains(['/', '\0']);
    if !whole || path[1..].split('\\').any(|part| part.is_empty() || part == "." || part == "..") {
        return false;
    }
    if remove {
        return !wildcard(r"\Microsoft\*", path);
    }
    !wildcard(r"\Microsoft\Windows\*", path) || OPTIONAL.iter().any(|pattern| wildcard(pattern, path))
}

#[cfg(not(windows))]
mod none {
    use crate::text::{Text, t};

    fn no_tasks() -> Text {
        t("Diese Aufgaben gibt es nur unter Windows", "Only Windows has these tasks")
    }

    pub(crate) fn is_on(_path: &str) -> Result<bool, Text> {
        Err(no_tasks())
    }

    pub(crate) fn may_switch(_path: &str) -> Result<(), Text> {
        Err(no_tasks())
    }

    pub(crate) fn switch(_path: &str, _on: bool) -> Result<(), Text> {
        Err(no_tasks())
    }

    pub(crate) fn definition(_path: &str) -> Result<Option<String>, Text> {
        Err(no_tasks())
    }

    pub(crate) fn remove(_path: &str) -> Result<(), Text> {
        Err(no_tasks())
    }

    pub(crate) fn restore(_path: &str, _definition: &str) -> Result<(), Text> {
        Err(no_tasks())
    }
}

#[cfg(windows)]
mod win {
    use super::may;
    use crate::sweep::missing::program_is_missing;
    use crate::sweep::{failed, rights};
    use crate::text::{Text, t};
    use serde::{Deserialize, Serialize};
    use std::sync::Once;
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT, CoCreateInstance, CoIncrementMTAUsage, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::System::TaskScheduler::{
        IExecAction, IRegisteredTask, ITaskService, TASK_ACTION_EXEC, TASK_ACTION_TYPE, TASK_CREATE,
        TASK_DONT_ADD_PRINCIPAL_ACE, TASK_LOGON_INTERACTIVE_TOKEN_OR_PASSWORD, TASK_LOGON_NONE, TASK_LOGON_PASSWORD,
        TASK_LOGON_TYPE, TaskScheduler,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{BSTR, Interface};

    /// Owner, group and access list, for `GetSecurityDescriptor`
    const RIGHTS: i32 = 1 | 2 | 4;

    /// Whoever asks for tasks, WMI or the apps of the Store calls this first. From then on COM is there for every thread
    /// that says nothing else, and it stays until the program ends.
    ///
    /// It is never given back: the end of the last thread that uses COM unloads the libraries, also under threads that
    /// never asked for it and are still at work in them. That ended the whole program while it read the apps.
    pub(crate) fn com() {
        static ONCE: Once = Once::new();
        // SAFETY: nothing is passed. Should it fail, the first question to COM says so.
        ONCE.call_once(|| _ = unsafe { CoIncrementMTAUsage() });
    }

    /// COM for a thread that works with the shell, which wants one of its own kind. Goes last, after everything that was
    /// created with it.
    pub(crate) struct Com(bool);

    impl Com {
        pub(crate) fn of(kind: COINIT) -> Self {
            // SAFETY: nothing is passed. If the thread already runs COM another way that is fine too, then it is not
            // ours to end.
            Self(unsafe { CoInitializeEx(None, kind) }.is_ok())
        }
    }

    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: belongs to the successful start above, on the same thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(crate) fn connect() -> windows::core::Result<ITaskService> {
        com();
        // SAFETY: COM runs. Empty values mean this computer and this user.
        unsafe {
            let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            service.Connect(&none, &none, &none, &none)?;
            Ok(service)
        }
    }

    /// Finds the task and does something with it. `None` when there is no such task.
    fn with<T>(path: &str, work: impl FnOnce(&IRegisteredTask) -> Result<T, Text>) -> Result<Option<T>, Text> {
        let service = connect().map_err(|e| failed(&e))?;
        // SAFETY: `service` is connected.
        let task = unsafe { service.GetFolder(&BSTR::from("\\")).and_then(|root| root.GetTask(&BSTR::from(path))) };
        match task {
            Ok(task) => work(&task).map(Some),
            Err(e) if [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND].iter().any(|gone| e.code() == gone.to_hresult()) => {
                Ok(None)
            }
            Err(e) => Err(failed(&e)),
        }
    }

    fn no_such(path: &str) -> Text {
        t(&format!("Die Aufgabe {path} gibt es nicht"), &format!("There is no task {path}"))
    }

    pub(crate) fn may_switch(path: &str) -> Result<(), Text> {
        // SAFETY: `task` is a task of the scheduler, valid during the call.
        let owner = |task: &IRegisteredTask| unsafe { task.GetSecurityDescriptor(1) }.map_err(|e| failed(&e));
        check(path, false).or_else(|why| match with(path, |task| Ok(is_of_a_user(&owner(task)?.to_string())))? {
            Some(true) => Ok(()),
            _ => Err(why),
        })
    }

    /// Windows makes its tasks as an administrator or as itself. One that a user made has nothing to do with it, even
    /// when it hides between them. `owner` is the short form, `O:` and an account.
    fn is_of_a_user(owner: &str) -> bool {
        ["O:S-1-5-21-", "O:S-1-12-1-"].iter().any(|user| owner.starts_with(user))
    }

    fn check(path: &str, remove: bool) -> Result<(), Text> {
        if may(path, remove) {
            return Ok(());
        }
        Err(t(&format!("Die Aufgabe {path} bleibt, wie sie ist"), &format!("The task {path} stays as it is")))
    }

    pub(crate) fn is_on(path: &str) -> Result<bool, Text> {
        // SAFETY: `task` is a task of the scheduler, valid during the call.
        with(path, |task| unsafe { task.Enabled() }.map(bool::from).map_err(|e| failed(&e)))?
            .ok_or_else(|| no_such(path))
    }

    pub(crate) fn switch(path: &str, on: bool) -> Result<(), Text> {
        may_switch(path)?;
        // SAFETY: as above.
        with(path, |task| unsafe { task.SetEnabled(on.into()) }.map_err(|e| failed(&e)))?.ok_or_else(|| no_such(path))
    }

    /// The task as the scheduler gives it out, and who may do what with it.
    #[derive(PartialEq, Serialize, Deserialize)]
    struct Saved {
        xml: String,
        rights: String,
    }

    fn saved(task: &IRegisteredTask) -> windows::core::Result<Saved> {
        // SAFETY: `task` is a task of the scheduler, valid during the calls.
        unsafe { Ok(Saved { xml: task.Xml()?.to_string(), rights: task.GetSecurityDescriptor(RIGHTS)?.to_string() }) }
    }

    /// `None` when it is gone. Refuses what could not come back, and a task whose program is there after all.
    pub(crate) fn definition(path: &str) -> Result<Option<String>, Text> {
        check(path, true)?;
        with(path, |task| {
            let (logon, user, programs) = about(task).map_err(|e| failed(&e))?;
            if [TASK_LOGON_PASSWORD, TASK_LOGON_INTERACTIVE_TOKEN_OR_PASSWORD].contains(&logon) {
                return Err(t(
                    &format!("{path} läuft mit einem Kennwort, das sich nicht sichern lässt"),
                    &format!("{path} runs with a password that cannot be saved"),
                ));
            }
            // The task of another user means the folders of that user.
            let own = rights::sid_of(&user).is_some_and(|sid| sid == rights::account());
            let missing = |program: &Option<String>| {
                let quoted = |p: &String| format!("\"{}\"", p.trim().trim_matches('"'));
                program.as_ref().is_some_and(|p| program_is_missing(&quoted(p), own))
            };
            if programs.is_empty() || !programs.iter().all(missing) {
                return Err(t(
                    &format!("Das Programm von {path} ist da oder nicht eindeutig"),
                    &format!("The program of {path} exists or is not clear"),
                ));
            }
            serde_json::to_string(&saved(task).map_err(|e| failed(&e))?).map_err(|e| failed(&e))
        })
    }

    /// How the task signs in, as whom, and the program of each action, `None` for one that is no program.
    fn about(task: &IRegisteredTask) -> windows::core::Result<(TASK_LOGON_TYPE, String, Vec<Option<String>>)> {
        // SAFETY: `task` is a task of the scheduler; every pointer is valid memory for its result.
        unsafe {
            let definition = task.Definition()?;
            let (mut logon, mut user) = (TASK_LOGON_TYPE::default(), BSTR::new());
            let principal = definition.Principal()?;
            principal.LogonType(&mut logon)?;
            principal.UserId(&mut user)?;
            let actions = definition.Actions()?;
            let mut count = 0;
            actions.Count(&mut count)?;
            let mut programs = Vec::new();
            for index in 1..=count {
                let action = actions.get_Item(index)?;
                let mut kind = TASK_ACTION_TYPE::default();
                action.Type(&mut kind)?;
                if kind != TASK_ACTION_EXEC {
                    programs.push(None);
                    continue;
                }
                let mut program = BSTR::new();
                action.cast::<IExecAction>()?.Path(&mut program)?;
                programs.push(Some(program.to_string()));
            }
            Ok((logon, user.to_string(), programs))
        }
    }

    pub(crate) fn remove(path: &str) -> Result<(), Text> {
        check(path, true)?;
        let service = connect().map_err(|e| failed(&e))?;
        let (folder, name) = path.rsplit_once('\\').unwrap_or_default();
        let folder = if folder.is_empty() { "\\" } else { folder };
        // SAFETY: `service` is connected.
        unsafe { service.GetFolder(&BSTR::from(folder)).and_then(|folder| folder.DeleteTask(&BSTR::from(name), 0)) }
            .map_err(|e| failed(&e))
    }

    /// Without the entries that a task gets from its folder: those come by themselves, and given they would be there
    /// twice.
    fn own_rights(rights: &str) -> String {
        let inherited = |entry: &str| entry.split(';').nth(1).is_some_and(|flags| flags.contains("ID"));
        rights.split_inclusive(')').filter(|entry| !inherited(entry)).collect()
    }

    /// Registers the task again, in its folder and with its rights. One that is there again is not replaced.
    pub(crate) fn restore(path: &str, definition: &str) -> Result<(), Text> {
        check(path, true)?;
        let old: Saved = serde_json::from_str(definition).map_err(|e| failed(&e))?;
        let service = connect().map_err(|e| failed(&e))?;
        let none = VARIANT::default();
        // SAFETY: `service` is connected, all values live during the call. The XML says who it runs as.
        let made = unsafe {
            service.GetFolder(&BSTR::from("\\")).and_then(|root| {
                let (path, xml) = (BSTR::from(path), BSTR::from(&old.xml));
                let task = root.RegisterTask(&path, &xml, TASK_CREATE.0, &none, &none, TASK_LOGON_NONE, &none)?;
                // Mostly the XML names the rights, or they are the usual ones. If not, someone had set them later.
                if !old.rights.is_empty() && saved(&task)?.rights != old.rights {
                    let rights = BSTR::from(own_rights(&old.rights));
                    task.SetSecurityDescriptor(&rights, TASK_DONT_ADD_PRINCIPAL_ACE.0).inspect_err(|_| {
                        let _ = root.DeleteTask(&path, 0);
                    })?;
                }
                Ok(())
            })
        };
        match made {
            Ok(()) => Ok(()),
            // Undone before, and only the note about it is missing
            Err(e) if e.code() == ERROR_ALREADY_EXISTS.to_hresult() => {
                let same = with(path, |task| Ok(saved(task).is_ok_and(|now| now == old)))?;
                if same == Some(true) { Ok(()) } else { Err(failed(&e)) }
            }
            Err(e) => Err(failed(&e)),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn rights_from_the_folder_are_left_out() {
            let all = "O:BAG:SYD:AI(A;;FA;;;BA)(A;ID;0x1f019f;;;BA)(A;OICIID;FA;;;SY)(A;;FR;;;SY)";
            assert_eq!(own_rights(all), "O:BAG:SYD:AI(A;;FA;;;BA)(A;;FR;;;SY)");
        }

        #[test]
        fn a_task_of_a_user_is_not_part_of_windows() {
            assert!(is_of_a_user("O:S-1-5-21-1-2-3-1001") && is_of_a_user("O:S-1-12-1-1-2-3-4"));
            for ours in ["O:BA", "O:SY", "O:LA", "O:S-1-5-80-1-2-3-4-5", ""] {
                assert!(!is_of_a_user(ours), "{ours}");
            }
        }

        /// Only reads. This task is part of every Windows.
        #[test]
        fn a_task_of_windows_is_read_but_never_removed() {
            let path = r"\Microsoft\Windows\Defrag\ScheduledDefrag";
            assert!(is_on(path).is_ok());
            assert!(switch(path, false).is_err() && definition(path).is_err() && remove(path).is_err());
            assert!(may_switch(path).is_err());
            assert_eq!(definition(r"\Surely Not\A Task"), Ok(None), "gone already");
            assert!(is_on(r"\Surely Not\A Task").is_err_and(|why| why.en.contains("no task")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_of_windows_are_on_the_list_or_stay() {
        assert!(may(r"\Some Updater", false) && may(r"\Some Maker\Updater", true));
        assert!(may(r"\Microsoft\Windows\Feedback\Siuf\DmClient", false));
        assert!(!may(r"\Microsoft\Windows\Feedback\Siuf\DmClient", true));
        assert!(!may(r"\microsoft\windows\Defrag\ScheduledDefrag", false));
        for odd in ["", "\\", "Name", r"\a\..\Microsoft\Windows\x", r"\a\\b", r"\a/b"] {
            assert!(!may(odd, false) && !may(odd, true), "{odd}");
        }
    }
}
