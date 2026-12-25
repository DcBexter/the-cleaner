//! A task of this user in the task scheduler. It runs with the ordinary rights of the user while he is signed in, not
//! on battery, and catches up on a run that was missed.

use super::{ARGS, Every};
use crate::elevate;
use crate::text::{Text, t};
use std::path::Path;
use windows::Win32::Foundation::{E_UNEXPECTED, ERROR_FILE_NOT_FOUND};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::BSTR;

/// Every user has his own, so two of them on one computer do not get in each other's way.
fn name() -> Result<String, Text> {
    elevate::own_sid().map(|sid| format!("The Cleaner {sid}")).map_err(|e| Text::same(e.to_string()))
}

fn failed(error: windows::core::Error) -> Text {
    Text::same(error.message())
}

/// COM on a thread of its own, so it does not matter how the caller uses it.
fn with_folder<T: Send>(work: impl FnOnce(&ITaskFolder) -> windows::core::Result<T> + Send) -> Result<T, Text> {
    let on_thread = || {
        // SAFETY: this thread is ours and has not set up COM yet. Every success is matched by CoUninitialize below,
        // when everything that was created here is gone.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        let done = (|| {
            // SAFETY: COM runs on this thread. Empty values mean this computer and this user.
            let folder = unsafe {
                let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
                let none = VARIANT::default();
                service.Connect(&none, &none, &none, &none)?;
                service.GetFolder(&BSTR::from("\\"))?
            };
            work(&folder)
        })();
        // SAFETY: see above.
        unsafe { CoUninitialize() };
        done
    };
    std::thread::scope(|scope| scope.spawn(on_thread).join())
        .unwrap_or_else(|_| Err(E_UNEXPECTED.into()))
        .map_err(failed)
}

pub(super) fn current(program: &Path) -> Option<Every> {
    current_of(&name().ok()?, program)
}

pub(super) fn set(program: &Path, every: Every) -> Result<(), Text> {
    set_to(&name()?, program, every)
}

pub(super) fn remove() -> Result<(), Text> {
    remove_of(&name()?)
}

fn current_of(name: &str, program: &Path) -> Option<Every> {
    let task = with_folder(|folder| {
        // SAFETY: `folder` is connected.
        unsafe {
            let task = folder.GetTask(&BSTR::from(name))?;
            Ok(task.Enabled()?.as_bool().then_some(task.Xml()?.to_string()))
        }
    });
    read(&task.ok()??, program)
}

/// What the task says, `None` when it starts another program.
fn read(xml: &str, program: &Path) -> Option<Every> {
    let command = xml.split_once("<Command>")?.1.split_once("</Command>")?.0;
    if !command.eq_ignore_ascii_case(&escaped(&program.to_string_lossy())) {
        return None;
    }
    [("<ScheduleByWeek>", Every::Week), ("<ScheduleByMonth>", Every::Month)]
        .into_iter()
        .find(|(mark, _)| xml.contains(mark))
        .map(|(_, every)| every)
}

fn set_to(name: &str, program: &Path, every: Every) -> Result<(), Text> {
    let sid = elevate::own_sid().map_err(|e| Text::same(e.to_string()))?;
    let xml = definition(program, every, &sid);
    with_folder(|folder| {
        let none = VARIANT::default();
        // SAFETY: `folder` is connected, all values live through the call. The user is in the definition.
        unsafe {
            folder.RegisterTask(
                &BSTR::from(name),
                &BSTR::from(xml),
                TASK_CREATE_OR_UPDATE.0,
                &none,
                &none,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &none,
            )
        }
        .map(|_| ())
    })
}

fn remove_of(name: &str) -> Result<(), Text> {
    with_folder(|folder| {
        // SAFETY: `folder` is connected.
        match unsafe { folder.DeleteTask(&BSTR::from(name), 0) } {
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(()),
            done => done,
        }
    })
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// At noon most computers are on. If not, the run follows as soon as this one is. A run that started goes on when the
/// cable is pulled, it is a matter of seconds.
fn definition(program: &Path, every: Every, sid: &str) -> String {
    let when = match every {
        Every::Week => {
            "<ScheduleByWeek><WeeksInterval>1</WeeksInterval><DaysOfWeek><Monday /></DaysOfWeek></ScheduleByWeek>"
                .to_owned()
        }
        Every::Month => {
            let months = [
                "January",
                "February",
                "March",
                "April",
                "May",
                "June",
                "July",
                "August",
                "September",
                "October",
                "November",
                "December",
            ];
            let months: String = months.iter().map(|month| format!("<{month} />")).collect();
            format!(
                "<ScheduleByMonth><DaysOfMonth><Day>1</Day></DaysOfMonth><Months>{months}</Months></ScheduleByMonth>"
            )
        }
    };
    let text = t("Räumt auf, was von selbst neu entsteht.", "Cleans up what is created again by itself.");
    let command = escaped(&program.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>The Cleaner</Author>
    <Description>{} {}</Description>
  </RegistrationInfo>
  <Triggers>
    <CalendarTrigger>
      <StartBoundary>2026-01-01T12:00:00</StartBoundary>
      {when}
    </CalendarTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT1H</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>{ARGS}</Arguments>
    </Exec>
  </Actions>
</Task>"#,
        text.de, text.en
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = r"C:\Programs\Tom & Jerry\the-cleaner-cli.exe";

    #[test]
    fn a_task_for_another_place_counts_as_none() {
        for every in [Every::Week, Every::Month] {
            let xml = definition(Path::new(PROGRAM), every, "S-1-5-21-1");
            assert_eq!(read(&xml, Path::new(PROGRAM)), Some(every));
            assert_eq!(read(&xml, Path::new(r"C:\Other\the-cleaner-cli.exe")), None);
        }
        assert_eq!(read("", Path::new(PROGRAM)), None);
    }

    /// Only on the runners of GitHub: sets up a real task, under a name of its own.
    #[test]
    fn system_a_task_comes_and_goes() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let name = format!("The Cleaner Test {}", crate::journal::new_run());
        let program = Path::new(PROGRAM);
        assert_eq!(current_of(&name, program), None);
        for every in [Every::Week, Every::Month] {
            set_to(&name, program, every).unwrap();
            assert_eq!(current_of(&name, program), Some(every), "also a second time");
        }
        remove_of(&name).unwrap();
        assert_eq!(current_of(&name, program), None);
        remove_of(&name).unwrap();
    }
}
