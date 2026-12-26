//! What the rules ask Windows: is there this registry key, where are the libraries, which recycle bin is ours. Reads
//! only.

use super::winapp2::{software, starts};
use crate::key::Key;
use crate::places;
use crate::sweep::{registry, rights};
use std::collections::HashSet;
use std::sync::OnceLock;
use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
    FOLDERID_Videos, SHLoadIndirectString,
};
use windows::core::HSTRING;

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
                _ => return is_there(hive, rest),
            };
            let name = name.split('\\').next().unwrap_or_default();
            if !names.is_empty() && !names.contains(&name.to_lowercase()) {
                return false;
            }
        }
        is_there(hive, rest)
    }
}

/// One that may not be read is there.
fn is_there(hive: &str, rest: &str) -> bool {
    matches!(Key::try_open(&format!("{hive}\\{rest}")), Ok(Some(_)) | Err(ERROR_ACCESS_DENIED))
}

/// The names of the keys in this one. None when it is not there.
pub fn subkeys(key: &str) -> Vec<String> {
    Key::open(key).map(|key| key.names()).unwrap_or_default()
}

/// The names of the subkeys, in lower case.
fn children(hive: &str, rest: &str) -> HashSet<String> {
    subkeys(&format!("{hive}\\{rest}")).iter().map(|name| name.to_lowercase()).collect()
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
    Some(places::known_folder(id)?.to_string_lossy().into_owned())
}

/// What Windows calls an app from the Store: `Microsoft.ScreenSketch_8wekyb3d8bbwe` is "Snipping Tool". The first
/// question takes some milliseconds for each app, so ask only for what is shown.
pub fn app_title(family: &str) -> Option<String> {
    const APPS: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\\
        Repository\\Packages";
    static INSTALLED: OnceLock<Vec<String>> = OnceLock::new();
    let installed =
        INSTALLED.get_or_init(|| Key::open(&format!("HKCU\\{APPS}")).map(|key| key.names()).unwrap_or_default());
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
    let sid = rights::account();
    if sid.is_empty() {
        return Vec::new();
    }
    let drives = rust_bausteine::files::drives();
    drives.iter().map(|drive| format!("{}$Recycle.Bin\\{sid}", drive.root.display())).collect()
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
