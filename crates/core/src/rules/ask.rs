//! What the rules ask Windows: is there this registry key, where are the libraries, which recycle bin is ours. Reads
//! only.

use super::winapp2::{software, starts};
use crate::sweep::registry;
use std::collections::HashSet;
use std::sync::OnceLock;
use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_READ, RegCloseKey, RegEnumKeyExW,
    RegOpenKeyExW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
    FOLDERID_Videos, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath, SHLoadIndirectString,
};
use windows::core::{HSTRING, PWSTR};

/// The names directly below the three `Software` keys, read once. Nearly all rules look for a program that is not here,
/// and that shows there without another question to Windows.
#[derive(Default)]
pub struct Registry {
    user: OnceLock<HashSet<String>>,
    machine: OnceLock<HashSet<String>>,
    machine_narrow: OnceLock<HashSet<String>>,
}

impl Registry {
    /// Is there this key? One that may not be read counts as there.
    pub fn exists(&self, hive: &str, rest: &str) -> bool {
        if let Some(below) = software(rest) {
            let (names, name) = match (hive, starts(below, "WOW6432Node\\")) {
                ("HKCU", _) => (self.user.get_or_init(|| children("HKCU", "Software")), below),
                ("HKLM", false) => (self.machine.get_or_init(|| children("HKLM", "Software")), below),
                ("HKLM", true) => {
                    let names = self.machine_narrow.get_or_init(|| children("HKLM", "Software\\WOW6432Node"));
                    (names, &below[12..])
                }
                _ => return open(hive, rest).is_some(),
            };
            let name = name.split('\\').next().unwrap_or_default();
            if !names.is_empty() && !names.contains(&name.to_lowercase()) {
                return false;
            }
        }
        open(hive, rest).is_some()
    }
}

/// An open key, or nothing for one that is there but may not be read.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: the handle comes from RegOpenKeyExW and is closed only here.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }
}

fn open(hive: &str, rest: &str) -> Option<Key> {
    let root = match hive {
        "HKCU" => HKEY_CURRENT_USER,
        "HKLM" => HKEY_LOCAL_MACHINE,
        "HKCR" => HKEY_CLASSES_ROOT,
        "HKU" => HKEY_USERS,
        _ => return None,
    };
    let mut key = HKEY::default();
    // SAFETY: the name ends with zero and lives through the call, `key` is valid memory for the result.
    match unsafe { RegOpenKeyExW(root, &HSTRING::from(rest), None, KEY_READ, &mut key) } {
        ERROR_SUCCESS => Some(Key(key)),
        ERROR_ACCESS_DENIED => Some(Key(HKEY::default())),
        _ => None,
    }
}

/// The names of the subkeys, in lower case.
fn children(hive: &str, rest: &str) -> HashSet<String> {
    subkeys(hive, rest).iter().map(|name| name.to_lowercase()).collect()
}

fn subkeys(hive: &str, rest: &str) -> Vec<String> {
    let mut names = Vec::new();
    let Some(key) = open(hive, rest).filter(|key| !key.0.is_invalid()) else { return names };
    // Windows allows 255 letters.
    let mut buffer = [0u16; 256];
    for index in 0.. {
        let mut len = buffer.len() as u32;
        // SAFETY: `buffer` has the length in `len`. The pointers left out are optional.
        let asked =
            unsafe { RegEnumKeyExW(key.0, index, Some(PWSTR(buffer.as_mut_ptr())), &mut len, None, None, None, None) };
        if asked != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buffer[..len as usize]));
    }
    names
}

/// Where a library of this user is.
pub fn library(name: &str) -> Option<String> {
    let id = match name {
        "PROFILE" => &FOLDERID_Profile,
        "DOCUMENTS" => &FOLDERID_Documents,
        "PICTURES" => &FOLDERID_Pictures,
        "MUSIC" => &FOLDERID_Music,
        "VIDEOS" => &FOLDERID_Videos,
        "DESKTOP" => &FOLDERID_Desktop,
        "DOWNLOADS" => &FOLDERID_Downloads,
        _ => return None,
    };
    // SAFETY: `id` lives through the call. The text belongs to us and is freed once, after it was copied. The flag says
    // not to look whether the folder is there, which could wait for a server.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let path = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        path
    }
}

/// What Windows calls an app from the Store: `Microsoft.ScreenSketch_8wekyb3d8bbwe` is "Snipping Tool". The first
/// question takes some milliseconds for each app, so ask only for what is shown.
pub fn app_title(family: &str) -> Option<String> {
    const APPS: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\\
        Repository\\Packages";
    static INSTALLED: OnceLock<Vec<String>> = OnceLock::new();
    let installed = INSTALLED.get_or_init(|| subkeys("HKCU", APPS));
    // Name_1.2.3.0_x64__publisher. Old versions may still be listed, only one of them knows its name.
    let (name, publisher) = family.rsplit_once('_')?;
    let (start, end) = (format!("{name}_"), format!("_{publisher}"));
    let ours = |full: &&String| {
        starts(full, &start) && full.len() > start.len() && full.to_lowercase().ends_with(&end.to_lowercase())
    };
    installed.iter().filter(ours).rev().find_map(|full| {
        let title = registry::value(&format!("HKCU\\{APPS}\\{full}"), "DisplayName").ok().flatten()?;
        let title = registry::text_of(&title);
        // The name in the language of Windows is in a file of the app: "ms-resource:AppName".
        let name = full.split('_').next()?;
        let place = match title.strip_prefix("ms-resource:") {
            None if title.starts_with('@') => title,
            None => return Some(title).filter(|title| !title.is_empty()),
            Some(whole) if whole.starts_with("//") => format!("@{{{full}?ms-resource:{whole}}}"),
            Some(part) if part.contains('/') => {
                format!("@{{{full}?ms-resource://{name}/{}}}", part.trim_start_matches('/'))
            }
            Some(part) => format!("@{{{full}?ms-resource://{name}/resources/{part}}}"),
        };
        let mut text = [0u16; 256];
        // SAFETY: the name ends with zero and lives through the call, the buffer goes along with its length.
        unsafe { SHLoadIndirectString(&HSTRING::from(place), &mut text, None) }.ok()?;
        let end = text.iter().position(|c| *c == 0)?;
        Some(String::from_utf16_lossy(&text[..end])).filter(|title| !title.is_empty())
    })
}

/// The recycle bin of this user on every drive. The folders of others stay out of it, also for an administrator.
pub fn recycle_bins() -> Vec<String> {
    let Some(sid) = own_sid() else { return Vec::new() };
    let drives = rust_bausteine::files::drives();
    drives.iter().map(|drive| format!("{}$Recycle.Bin\\{sid}", drive.root.display())).collect()
}

/// The number Windows knows this user by: `S-1-5-21-…`.
fn own_sid() -> Option<String> {
    let mut token = HANDLE::default();
    // SAFETY: the pseudo handle of this process is always valid, `token` is valid memory for the result.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
    // u64, so TOKEN_USER lies on an address it may lie on. A SID has at most 68 bytes.
    let mut buffer = [0u64; 16];
    let mut len = 0;
    // SAFETY: the buffer has the length that is passed.
    let asked = unsafe {
        GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), size_of_val(&buffer) as u32, &mut len)
    };
    // SAFETY: the handle comes from the call above and is closed only here.
    let _ = unsafe { CloseHandle(token) };
    asked.ok()?;
    let mut text = PWSTR::null();
    // SAFETY: Windows filled the buffer with a TOKEN_USER, and the SID it points to lies in the same buffer. The text
    // belongs to us and is freed once, after it was copied.
    unsafe {
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_recycle_bin_has_the_number_of_the_user() {
        let bins = recycle_bins();
        assert!(bins.iter().all(|bin| bin.contains(":\\$Recycle.Bin\\S-1-5-")), "{bins:?}");
        assert!(!bins.is_empty() && library("DOCUMENTS").is_some());
    }
}
