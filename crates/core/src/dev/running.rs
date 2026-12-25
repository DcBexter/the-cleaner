//! Where the running programs come from: a build folder or a version with a running program in it is in use.

use super::paths::key;
use std::path::PathBuf;

/// The program files of all processes of this user, on Linux also their current folders. As [`key`]s.
pub(super) fn places() -> Vec<String> {
    let mut all: Vec<String> = ask().iter().map(|path| key(path)).collect();
    all.sort();
    all.dedup();
    all
}

#[cfg(unix)]
fn ask() -> Vec<PathBuf> {
    let processes = std::fs::read_dir("/proc").into_iter().flatten().flatten().map(|entry| entry.path());
    // Links of processes that belong to somebody else cannot be read, and those are not the ones that count.
    processes.flat_map(|p| [p.join("exe"), p.join("cwd")]).filter_map(|link| std::fs::read_link(link).ok()).collect()
}

#[cfg(windows)]
fn ask() -> Vec<PathBuf> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;
    let mut found = Vec::new();
    // SAFETY: no pointers are passed. The handle is ours and closed once below.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return found };
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: `entry` is valid memory and `dwSize` holds its size, as the call demands.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) };
    let mut name = vec![0u16; 32 * 1024];
    while more.is_ok() {
        // SAFETY: no pointers. Processes of the system refuse, and those are not the ones that count.
        if let Ok(process) = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) } {
            let mut length = name.len() as u32;
            // SAFETY: `name` has room for `length` characters, and `length` says afterwards how many were written.
            let asked = unsafe {
                QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut length)
            };
            if asked.is_ok() {
                found.push(PathBuf::from(String::from_utf16_lossy(&name[..length as usize])));
            }
            // SAFETY: the handle was opened above and is closed only here.
            let _ = unsafe { CloseHandle(process) };
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    // SAFETY: the handle comes from the call above and is closed only here.
    let _ = unsafe { CloseHandle(snapshot) };
    found
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_test_is_found() {
        let own = super::key(&std::env::current_exe().unwrap());
        assert!(super::places().contains(&own), "{own}");
    }
}
