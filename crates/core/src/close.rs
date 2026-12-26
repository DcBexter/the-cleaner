//! Programs that stand in the way of a cleaning are asked to close, just as if somebody had closed their window. So they
//! can still ask about work that is not saved. Only on a second yes they are ended.

use crate::context::{self, Process};
use crate::finding::Finding;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// A program that has to be closed first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// The name of its process, as in [`Finding::busy`]
    pub name: String,
    /// It has a window, so it closes in order. The others work unseen, and somebody may count on them.
    pub window: bool,
}

/// So long a program may take to save and to close.
const PATIENCE: Duration = Duration::from_secs(10);
/// One that is ended is gone at once.
const AFTER_END: Duration = Duration::from_secs(3);

/// Nothing works without these, or they are what the user looks at.
const NEVER: &[&str] = &[
    "explorer",
    "csrss",
    "winlogon",
    "wininit",
    "services",
    "lsass",
    "smss",
    "svchost",
    "dwm",
    "sihost",
    "ctfmon",
    "taskhostw",
    "conhost",
    "runtimebroker",
    "applicationframehost",
    "startmenuexperiencehost",
    "shellexperiencehost",
    "searchhost",
    "textinputhost",
    "systemd",
    "init",
    "dbus-daemon",
    "dbus-broker",
    "gnome-shell",
    "plasmashell",
    "kwin_wayland",
    "kwin_x11",
    "xorg",
    "xwayland",
    "cinnamon",
    "xfce4-session",
];

/// Docker itself. Its images go only while it runs, but its disk shrinks only while it does not.
const DOCKER: &[&str] = &["com.docker.backend", "docker desktop", "dockerd", "vmmemwsl"];

/// The name of a process as people know it: chrome → Chrome
pub fn shown(process: &str) -> String {
    match process.to_lowercase().as_str() {
        "com.docker.backend" | "dockerd" => return "Docker".to_owned(),
        "vmmemwsl" => return "WSL".to_owned(),
        _ => {}
    }
    let mut letters = process.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// The programs these findings wait for. Docker is left out while images of it are to go: closed, it cannot delete them.
/// What needs it closed stays open then, and can go right afterwards.
fn waited_for(findings: &[Finding]) -> Vec<&String> {
    let images = findings.iter().any(|finding| finding.id.starts_with("image:docker:"));
    let stays = |name: &&String| images && DOCKER.contains(&name.to_lowercase().as_str());
    findings.iter().flat_map(|finding| &finding.busy).filter(|name| !stays(name)).collect()
}

/// Which of the programs these findings wait for run right now and can be closed.
pub fn in_the_way(findings: &[Finding]) -> Vec<Program> {
    let mut names = waited_for(findings);
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    if names.is_empty() {
        return Vec::new();
    }
    let all = context::processes();
    let (above, windows) = (above_us(&all), system::with_window());
    let program = |name: &String| {
        let mut own = all.iter().filter(|process| process.is(name) && closable(process, &above)).peekable();
        own.peek()?;
        Some(Program { name: name.clone(), window: own.any(|process| system::has_window(process, &windows)) })
    };
    names.into_iter().filter_map(program).collect()
}

/// Asks these programs to close, or ends them when `end` is set. Waits until they are gone, and tells which are not.
pub fn close(names: &[String], end: bool, cancelled: &dyn Fn() -> bool) -> Vec<String> {
    let all = context::processes();
    let above = above_us(&all);
    let meant = |process: &&Process| names.iter().any(|name| process.is(name)) && closable(process, &above);
    let ids: HashSet<u32> = all.iter().filter(meant).map(|process| process.id).collect();
    let asked = if end { system::end(&ids) } else { system::ask(&ids) };
    let (start, patience) = (Instant::now(), if end { AFTER_END } else { PATIENCE });
    loop {
        let now = context::processes();
        let waiting = now.iter().any(|process| asked.contains(&process.id));
        if !waiting || start.elapsed() > patience || cancelled() {
            let left = |name: &&String| now.iter().any(|process| process.is(name));
            return names.iter().filter(left).cloned().collect();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// This process and those that started it: whoever starts us from a terminal does not want to lose it.
fn above_us(all: &[Process]) -> HashSet<u32> {
    let mut above = HashSet::new();
    let mut next = Some(std::process::id());
    while let Some(id) = next.filter(|id| *id != 0 && above.insert(*id)) {
        next = system::parent(all, id);
    }
    above
}

fn closable(process: &Process, above: &HashSet<u32>) -> bool {
    process.ours && !above.contains(&process.id) && !NEVER.iter().any(|name| process.is(name))
}

#[cfg(windows)]
mod system {
    use super::Process;
    use std::collections::HashSet;
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
    };
    use windows::core::BOOL;

    /// The main windows that can be seen, with their processes.
    fn windows() -> Vec<(HWND, u32)> {
        extern "system" fn each(window: HWND, list: LPARAM) -> BOOL {
            // SAFETY: `list` is the vector below, which lives during the call, and nobody else uses it.
            let list = unsafe { &mut *(list.0 as *mut Vec<(HWND, u32)>) };
            let mut id = 0;
            // SAFETY: only questions about a window. When it is gone they answer with nothing.
            unsafe {
                if IsWindowVisible(window).as_bool() && GetWindow(window, GW_OWNER).is_err() {
                    GetWindowThreadProcessId(window, Some(&mut id));
                    list.push((window, id));
                }
            }
            true.into()
        }
        let mut list: Vec<(HWND, u32)> = Vec::new();
        // SAFETY: `each` has the right form, and the vector lives until the call is over.
        let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut list as isize)) };
        list
    }

    pub(super) fn with_window() -> HashSet<u32> {
        windows().into_iter().map(|(_, id)| id).collect()
    }

    pub(super) fn has_window(process: &Process, windows: &HashSet<u32>) -> bool {
        windows.contains(&process.id)
    }

    /// The same message as a click on the cross in the title bar.
    pub(super) fn ask(ids: &HashSet<u32>) -> HashSet<u32> {
        let meant = windows().into_iter().filter(|(_, id)| ids.contains(id));
        meant
            // SAFETY: only puts a message into the queue of the window. A window that is gone gets none.
            .filter(|(window, _)| unsafe { PostMessageW(Some(*window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok())
            .map(|(_, id)| id)
            .collect()
    }

    pub(super) fn end(ids: &HashSet<u32>) -> HashSet<u32> {
        let end = |id: &&u32| {
            // SAFETY: opens a process by its number, and Windows checks whether we may.
            let Ok(process) = (unsafe { OpenProcess(PROCESS_TERMINATE, false, **id) }) else { return false };
            // SAFETY: the handle is open with the right to do this, and is closed only here.
            unsafe {
                let done = TerminateProcess(process, 1).is_ok();
                let _ = CloseHandle(process);
                done
            }
        };
        ids.iter().filter(end).copied().collect()
    }

    pub(super) fn parent(all: &[Process], id: u32) -> Option<u32> {
        all.iter().find(|process| process.id == id).map(|process| process.parent)
    }
}

#[cfg(unix)]
mod system {
    use super::Process;
    use std::collections::HashSet;
    use std::fs;

    pub(super) fn with_window() -> HashSet<u32> {
        HashSet::new()
    }

    /// Under Wayland nobody tells which windows there are. What belongs to no terminal was started from the desktop.
    pub(super) fn has_window(process: &Process, _: &HashSet<u32>) -> bool {
        field(process.id, 4) == Some(0)
    }

    pub(super) fn ask(ids: &HashSet<u32>) -> HashSet<u32> {
        signal(ids, libc::SIGTERM)
    }

    pub(super) fn end(ids: &HashSet<u32>) -> HashSet<u32> {
        signal(ids, libc::SIGKILL)
    }

    fn signal(ids: &HashSet<u32>, signal: libc::c_int) -> HashSet<u32> {
        // 0 and negative numbers would mean whole groups of processes.
        let one = |id: &u32| libc::pid_t::try_from(*id).ok().filter(|id| *id > 1);
        // SAFETY: takes two numbers, and the kernel checks whether we may.
        ids.iter().filter(|id| one(id).is_some_and(|id| unsafe { libc::kill(id, signal) } == 0)).copied().collect()
    }

    pub(super) fn parent(_: &[Process], id: u32) -> Option<u32> {
        field(id, 1)
    }

    /// A field of `/proc/…/stat`, counted from behind the name, which may contain anything: 0 is the state, 1 the
    /// parent, 4 the terminal.
    fn field(id: u32, at: usize) -> Option<u32> {
        let stat = fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
        stat.rsplit_once(')')?.1.split_whitespace().nth(at)?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neither_we_nor_the_system_are_ever_closed() {
        let process = |id, name: &str| Process { id, parent: 0, names: vec![name.to_owned()], ours: true };
        let above = HashSet::from([7]);
        assert!(closable(&process(8, "chrome"), &above));
        assert!(!closable(&process(7, "chrome"), &above), "it started us");
        assert!(!closable(&process(8, "explorer"), &above));
        assert!(!closable(&Process { ours: false, ..process(8, "chrome") }, &above), "somebody else's");
        let all = context::processes();
        let above = above_us(&all);
        assert!(above.contains(&std::process::id()) && above.len() > 1, "{above:?}");
    }

    /// Both at once cannot work: once Docker was closed for its disk, and then no image could be deleted.
    #[test]
    fn docker_stays_open_while_its_images_are_to_go() {
        let finding = |id: &str, busy: &[&str]| {
            let mut finding = crate::demo::findings().remove(0);
            finding.id = id.to_owned();
            finding.busy = busy.iter().map(|name| (*name).to_owned()).collect();
            finding
        };
        let disk = finding("image:c:/docker_data.vhdx", &["vmmemWSL", "com.docker.backend"]);
        let images = finding("image:docker:images", &[]);
        let logs = finding("own:x", &["Docker Desktop", "chrome"]);
        assert_eq!(waited_for(&[disk.clone(), logs.clone()]).len(), 4);
        assert_eq!(waited_for(&[disk, images, logs]), ["chrome"]);
    }

    #[test]
    fn programs_have_the_name_people_know() {
        assert_eq!(["chrome", "com.docker.backend", "vmmemWSL", ""].map(shown), ["Chrome", "Docker", "WSL", ""]);
    }
}
