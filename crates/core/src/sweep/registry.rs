//! Saves, changes and restores registry values and keys. Only what is on the fixed list (`allowed`) is ever touched,
//! whatever a finding asks for.
// Area kern-aenderungen: whole trees with the limits of `Change::RegKey`, and the full list for the orphans. A key with
// subkeys is refused until then.

use crate::finding::{Change, RegData};
use crate::text::{Text, t};
use serde::{Deserialize, Serialize};

/// A key as it was, with its values (name, type and data). Restoring writes exactly that again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedKey {
    pub key: String,
    pub values: Vec<(String, RegData)>,
}

/// Where values may be deleted: autostart.
const RUN_KEYS: &[&str] = &[
    "\\software\\microsoft\\windows\\currentversion\\run",
    "\\software\\wow6432node\\microsoft\\windows\\currentversion\\run",
];
/// Where values may be written: on and off for autostart, as the task manager does it.
const APPROVED: &str = "\\software\\microsoft\\windows\\currentversion\\explorer\\startupapproved\\";
/// The variables of the user, for PATH.
const USER_ENVIRONMENT: &str = "hkcu\\environment";
const APP_PATHS: &str = "\\currentversion\\app paths\\";

/// May `sweep` make this change? The list is small and fixed: what is missing here stays as it is. Services are never
/// changed here, that is what `Change::Service` is for.
pub(crate) fn allowed(change: &Change) -> Result<(), Text> {
    let one_level = |rest: &str| !rest.is_empty() && !rest.contains('\\');
    let (key, ok) = match change {
        Change::RegSet { key, name, .. } => {
            let lower = key.to_ascii_lowercase();
            let approved = is_hive(&lower) && lower[4..].strip_prefix(APPROVED).is_some_and(one_level);
            (key, !name.is_empty() && (approved || lower == USER_ENVIRONMENT))
        }
        Change::RegValue { key, name } => {
            let lower = key.to_ascii_lowercase();
            (key, !name.is_empty() && is_hive(&lower) && RUN_KEYS.contains(&&lower[4..]))
        }
        Change::RegKey { key } => {
            let lower = key.to_ascii_lowercase();
            (key, is_hive(&lower) && lower.split_once(APP_PATHS).is_some_and(|(_, rest)| one_level(rest)))
        }
        _ => return Err(t("Keine Änderung der Registry", "Not a registry change")),
    };
    if ok { Ok(()) } else { Err(t(&format!("{key} wird nicht angefasst"), &format!("{key} is never touched"))) }
}

fn is_hive(lower: &str) -> bool {
    lower.starts_with("hklm\\") || lower.starts_with("hkcu\\")
}

#[cfg(windows)]
pub(crate) use win::{delete_key, delete_value, restore, set_value, subkeys, tree, value, values_of};

#[cfg(not(windows))]
pub(crate) use none::{delete_key, delete_value, restore, set_value, tree, value};

#[cfg(not(windows))]
mod none {
    use super::*;

    fn no_registry() -> Text {
        t("Registry gibt es nur unter Windows", "Only Windows has a registry")
    }

    pub(crate) fn value(_key: &str, _name: &str) -> Result<Option<RegData>, Text> {
        Err(no_registry())
    }

    pub(crate) fn tree(_key: &str) -> Result<Vec<SavedKey>, Text> {
        Err(no_registry())
    }

    pub(crate) fn set_value(_key: &str, _name: &str, _data: &RegData) -> Result<(), Text> {
        Err(no_registry())
    }

    pub(crate) fn delete_value(_key: &str, _name: &str) -> Result<(), Text> {
        Err(no_registry())
    }

    pub(crate) fn delete_key(_key: &str) -> Result<(), Text> {
        Err(no_registry())
    }

    pub(crate) fn restore(_keys: &[SavedKey]) -> Result<(), Text> {
        Err(no_registry())
    }
}

#[cfg(windows)]
mod win {
    use super::{RegData, SavedKey};
    use crate::text::{Text, t};
    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, WIN32_ERROR,
    };
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS,
        REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW,
        RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows::core::{PCWSTR, PWSTR};

    /// An open key, closed when it goes out of scope.
    struct Hkey(HKEY);

    impl Drop for Hkey {
        fn drop(&mut self) {
            // SAFETY: the handle comes from RegOpenKeyExW or RegCreateKeyExW and is closed only here.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    fn done(rc: WIN32_ERROR, what: &str) -> Result<(), Text> {
        if rc == ERROR_SUCCESS {
            return Ok(());
        }
        Err(t(&format!("{what}: Windows meldet Fehler {}", rc.0), &format!("{what}: Windows reports error {}", rc.0)))
    }

    /// Splits `HKLM\\path` into the root and the path below it. There are no other roots.
    fn split(key: &str) -> Result<(HKEY, &str), Text> {
        match key.split_once('\\') {
            Some((hive, path)) if hive.eq_ignore_ascii_case("HKLM") => Ok((HKEY_LOCAL_MACHINE, path)),
            Some((hive, path)) if hive.eq_ignore_ascii_case("HKCU") => Ok((HKEY_CURRENT_USER, path)),
            _ => Err(t(&format!("{key}: unbekannte Wurzel"), &format!("{key}: unknown root"))),
        }
    }

    fn open(key: &str, access: REG_SAM_FLAGS) -> Result<Hkey, Text> {
        let (root, path) = split(key)?;
        let wide = wide(path);
        let mut out = HKEY::default();
        // SAFETY: `wide` ends with zero and lives during the call, `out` is valid memory for the result.
        done(unsafe { RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), None, access, &mut out) }, key)?;
        Ok(Hkey(out))
    }

    /// The value as it is now, `None` when there is no such value.
    pub(crate) fn value(key: &str, name: &str) -> Result<Option<RegData>, Text> {
        let hkey = open(key, KEY_READ)?;
        let wide_name = wide(name);
        let mut kind = REG_VALUE_TYPE(0);
        let mut len = 0u32;
        // SAFETY: without a buffer Windows only tells type and length.
        let rc = unsafe {
            RegQueryValueExW(hkey.0, PCWSTR(wide_name.as_ptr()), None, Some(&mut kind), None, Some(&mut len))
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        done(rc, name)?;
        let mut data = vec![0u8; len as usize];
        // SAFETY: `data` has exactly the length Windows just told. If it has grown since, the call fails.
        let rc = unsafe {
            RegQueryValueExW(
                hkey.0,
                PCWSTR(wide_name.as_ptr()),
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut len),
            )
        };
        done(rc, name)?;
        data.truncate(len as usize);
        Ok(Some(RegData { kind: kind.0, data }))
    }

    /// The key with its values, for `Before::Registry`. One with subkeys is refused.
    pub(crate) fn tree(key: &str) -> Result<Vec<SavedKey>, Text> {
        let hkey = open(key, KEY_READ)?;
        if has_subkeys(&hkey) {
            return Err(t(&format!("{key} hat Unterschlüssel"), &format!("{key} has subkeys")));
        }
        Ok(vec![SavedKey { key: key.to_owned(), values: values(&hkey, key)? }])
    }

    /// The names of all keys directly below this one. Empty when it is missing or may not be read.
    pub(crate) fn subkeys(key: &str) -> Vec<String> {
        let Ok(hkey) = open(key, KEY_READ) else { return Vec::new() };
        let mut names = Vec::new();
        loop {
            // No name of a key is longer than 255 characters.
            let (mut name, mut length) = ([0u16; 256], 256u32);
            let (at, out) = (names.len() as u32, Some(PWSTR(name.as_mut_ptr())));
            // SAFETY: `name` has room for `length` characters, the other results are not wanted.
            if unsafe { RegEnumKeyExW(hkey.0, at, out, &mut length, None, None, None, None) } != ERROR_SUCCESS {
                return names;
            }
            names.push(String::from_utf16_lossy(&name[..length as usize]));
        }
    }

    /// All values of a key, only for reading: whether there are keys below does not matter.
    pub(crate) fn values_of(key: &str) -> Vec<(String, RegData)> {
        open(key, KEY_READ).and_then(|hkey| values(&hkey, key)).unwrap_or_default()
    }

    fn has_subkeys(hkey: &Hkey) -> bool {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` has the length in `len`. The optional pointers stay empty.
        let rc = unsafe { RegEnumKeyExW(hkey.0, 0, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
        // Only "no more" means empty. Any other error counts as a subkey, so nothing is deleted.
        rc != ERROR_NO_MORE_ITEMS
    }

    /// All values of a key. One that does not fit ends it all: there would be no backup of it.
    fn values(hkey: &Hkey, key: &str) -> Result<Vec<(String, RegData)>, Text> {
        let mut out = Vec::new();
        let mut data = vec![0u8; 64 * 1024];
        let mut name = vec![0u16; 16_384];
        for index in 0..u32::MAX {
            let mut name_len = name.len() as u32;
            let mut kind = 0u32;
            let mut data_len = data.len() as u32;
            // SAFETY: every pointer has the length that stands in its counter.
            let rc = unsafe {
                RegEnumValueW(
                    hkey.0,
                    index,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == ERROR_MORE_DATA {
                return Err(t("Ein Wert ist zu groß zum Sichern", "A value is too large to save"));
            }
            done(rc, key)?;
            let name = String::from_utf16_lossy(&name[..name_len as usize]);
            out.push((name, RegData { kind, data: data[..data_len as usize].to_vec() }));
        }
        Ok(out)
    }

    pub(crate) fn set_value(key: &str, name: &str, data: &RegData) -> Result<(), Text> {
        restore(&[SavedKey { key: key.to_owned(), values: vec![(name.to_owned(), data.clone())] }])
    }

    pub(crate) fn delete_value(key: &str, name: &str) -> Result<(), Text> {
        let hkey = open(key, KEY_SET_VALUE)?;
        let wide_name = wide(name);
        // SAFETY: `wide_name` ends with zero and lives during the call.
        done(unsafe { RegDeleteValueW(hkey.0, PCWSTR(wide_name.as_ptr())) }, name)
    }

    /// Deletes a key without subkeys. Windows refuses one that has some.
    pub(crate) fn delete_key(key: &str) -> Result<(), Text> {
        let (root, path) = split(key)?;
        let wide_path = wide(path);
        // SAFETY: `wide_path` ends with zero and lives during the call.
        done(unsafe { RegDeleteKeyW(root, PCWSTR(wide_path.as_ptr())) }, key)
    }

    /// Creates the keys if they are missing and writes the saved values with type and data.
    pub(crate) fn restore(keys: &[SavedKey]) -> Result<(), Text> {
        for saved in keys {
            let (root, path) = split(&saved.key)?;
            let wide_path = wide(path);
            let mut out = HKEY::default();
            // SAFETY: `wide_path` ends with zero, `out` is valid memory for the new handle.
            let rc = unsafe {
                RegCreateKeyExW(
                    root,
                    PCWSTR(wide_path.as_ptr()),
                    None,
                    None,
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    None,
                    &mut out,
                    None,
                )
            };
            done(rc, &saved.key)?;
            let hkey = Hkey(out);
            for (name, value) in &saved.values {
                let wide_name = wide(name);
                // SAFETY: `wide_name` ends with zero, the data lives during the call.
                let rc = unsafe {
                    RegSetValueExW(
                        hkey.0,
                        PCWSTR(wide_name.as_ptr()),
                        None,
                        REG_VALUE_TYPE(value.kind),
                        Some(value.data.as_slice()),
                    )
                };
                done(rc, name)?;
            }
        }
        Ok(())
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value_in(key: &str) -> Change {
        Change::RegValue { key: key.to_owned(), name: "App".to_owned() }
    }

    fn set_in(key: &str) -> Change {
        let after = RegData { kind: 3, data: vec![3] };
        Change::RegSet { key: key.to_owned(), name: "App".to_owned(), before: None, after }
    }

    #[test]
    fn only_the_listed_places_are_allowed() {
        assert!(allowed(&value_in(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run")).is_ok());
        assert!(allowed(&value_in(r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run")).is_ok());
        let app_path = r"HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\tool.exe";
        assert!(allowed(&Change::RegKey { key: app_path.to_owned() }).is_ok());
        let approved = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
        assert!(allowed(&set_in(approved)).is_ok());
        assert!(allowed(&set_in(r"HKCU\Environment")).is_ok());
    }

    #[test]
    fn everything_else_is_refused() {
        for key in [
            r"HKCU\Software\The Cleaner Test\x",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Sub",
            r"HKCU\Software\Other\Software\Microsoft\Windows\CurrentVersion\Run",
            "HKCU",
            "ä",
        ] {
            assert!(allowed(&value_in(key)).is_err() && allowed(&set_in(key)).is_err(), "{key}");
        }
        let run = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        assert!(allowed(&Change::RegValue { key: run.to_owned(), name: String::new() }).is_err(), "the default value");
        for key in [
            r"HKLM\SYSTEM\CurrentControlSet\Services\Old",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer",
            r"HKLM\SOFTWARE",
        ] {
            assert!(allowed(&Change::RegKey { key: key.to_owned() }).is_err(), "{key}");
        }
    }

    /// Works in a branch of its own that carries a run number, so nothing real is touched.
    #[cfg(windows)]
    #[test]
    fn values_and_keys_come_back_with_type_and_bytes() {
        let branch = format!(r"HKCU\Software\The Cleaner Test\{}", crate::journal::new_run());
        // A valid text (UTF-16 with a zero at the end), as Windows stores it
        let data = RegData { kind: 1, data: vec![b'x', 0, 0, 0] };
        set_value(&branch, "App", &data).unwrap();
        assert_eq!(value(&branch, "App").unwrap(), Some(data.clone()));
        assert_eq!(value(&branch, "Other").unwrap(), None);

        let saved = tree(&branch).unwrap();
        delete_key(&branch).unwrap();
        assert!(tree(&branch).is_err(), "gone");
        restore(&saved).unwrap();
        assert_eq!(tree(&branch).unwrap(), saved);

        delete_value(&branch, "App").unwrap();
        assert_eq!(value(&branch, "App").unwrap(), None);
        delete_key(&branch).unwrap();
        // Leaves nothing behind. Fails while another test run still has a branch here, and that is fine.
        let _ = delete_key(r"HKCU\Software\The Cleaner Test");
    }
}
