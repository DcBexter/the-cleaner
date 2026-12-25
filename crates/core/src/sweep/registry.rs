//! Registry-Werte und -Schlüssel sichern, löschen und zurückholen. Nur `sweep` und `journal` rufen das auf. Erlaubt ist
//! nur, was die Suche meldet (`allowed`). Alles andere bleibt, auch wenn ein Fund es verlangt.

use crate::finding::Change;

#[cfg(not(windows))]
const NO_REGISTRY: &str = "Registry gibt es nur unter Windows";

/// Die Stellen, die wir anfassen dürfen: Autostart (Run), Startpfade (App Paths) und Dienste ohne Unterschlüssel.
const RUN_KEYS: &[&str] = &[
    "\\software\\microsoft\\windows\\currentversion\\run",
    "\\software\\wow6432node\\microsoft\\windows\\currentversion\\run",
];
const APP_PATHS: &str = "\\currentversion\\app paths\\";
const SERVICES: &str = "hklm\\system\\currentcontrolset\\services\\";

/// Prüft, ob `sweep` diese Registry-Änderung ausführen darf. Die Liste ist klein und fest: Was hier fehlt, bleibt stehen.
pub(crate) fn allowed(change: &Change) -> Result<(), String> {
    let ok = match change {
        Change::RegValue { key, name } => {
            let key = key.to_ascii_lowercase();
            !name.is_empty() && is_hive(&key) && RUN_KEYS.iter().any(|run| key.ends_with(run))
        }
        Change::RegKey { key } => {
            let key = key.to_ascii_lowercase();
            let one_level = |rest: &str| !rest.is_empty() && !rest.contains('\\');
            let service = key.strip_prefix(SERVICES).is_some_and(one_level);
            let app_path = is_hive(&key) && key.split_once(APP_PATHS).is_some_and(|(_, rest)| one_level(rest));
            service || app_path
        }
        _ => false,
    };
    if ok { Ok(()) } else { Err(format!("{} wird nicht angefasst", key_of(change))) }
}

fn is_hive(lower: &str) -> bool {
    lower.starts_with("hklm\\") || lower.starts_with("hkcu\\")
}

fn key_of(change: &Change) -> &str {
    match change {
        Change::RegValue { key, .. } | Change::RegKey { key } => key,
        _ => "",
    }
}

#[cfg(windows)]
pub(crate) use win::{delete_key, delete_value, restore, snapshot};

#[cfg(not(windows))]
pub(crate) fn snapshot(_key: &str, _value: Option<&str>) -> Result<Vec<crate::journal::SavedValue>, String> {
    Err(NO_REGISTRY.to_owned())
}

#[cfg(not(windows))]
pub(crate) fn delete_value(_key: &str, _name: &str) -> Result<(), String> {
    Err(NO_REGISTRY.to_owned())
}

#[cfg(not(windows))]
pub(crate) fn delete_key(_key: &str) -> Result<(), String> {
    Err(NO_REGISTRY.to_owned())
}

#[cfg(not(windows))]
pub(crate) fn restore(_key: &str, _values: &[crate::journal::SavedValue]) -> Result<(), String> {
    Err(NO_REGISTRY.to_owned())
}

#[cfg(windows)]
mod win {
    use crate::journal::SavedValue;
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_VALUE_TYPE,
        RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use windows::core::{PCWSTR, PWSTR};

    /// Ein offener Schlüssel, wird beim Verlassen des Gültigkeitsbereichs geschlossen.
    struct Hkey(HKEY);

    impl Drop for Hkey {
        fn drop(&mut self) {
            // SAFETY: der Griff kommt aus RegOpenKeyExW oder RegCreateKeyExW und wird nur hier einmal geschlossen.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    /// Zerlegt `HKLM\Pfad` in die Wurzel und den Pfad darunter. Andere Wurzeln gibt es nicht.
    fn split(key: &str) -> Result<(HKEY, &str), String> {
        let (hive, path) = key.split_once('\\').ok_or_else(|| format!("{key}: kein Schlüssel"))?;
        let root = match hive.to_ascii_uppercase().as_str() {
            "HKLM" => HKEY_LOCAL_MACHINE,
            "HKCU" => HKEY_CURRENT_USER,
            _ => return Err(format!("{key}: unbekannte Wurzel")),
        };
        Ok((root, path))
    }

    fn open(key: &str, access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Result<Hkey, String> {
        let (root, path) = split(key)?;
        let wide = wide(path);
        let mut out = HKEY::default();
        // SAFETY: wide ist nullterminiert und lebt während des Aufrufs. out ist gültiger Speicher für das Ergebnis.
        let rc = unsafe { RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), None, access, &mut out) };
        if rc == ERROR_SUCCESS { Ok(Hkey(out)) } else { Err(format!("{key} nicht offen ({})", rc.0)) }
    }

    /// Der Wert oder alle Werte, wie sie jetzt sind. Ein Schlüssel mit Unterschlüsseln wird nicht angefasst.
    pub(crate) fn snapshot(key: &str, value: Option<&str>) -> Result<Vec<SavedValue>, String> {
        let hkey = open(key, KEY_READ)?;
        match value {
            Some(name) => Ok(vec![read_value(&hkey, name)?]),
            None => {
                if has_subkeys(&hkey) {
                    return Err(format!("{key} hat Unterschlüssel, nichts angefasst"));
                }
                read_all(&hkey)
            }
        }
    }

    fn has_subkeys(hkey: &Hkey) -> bool {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: buf hat die Länge, die len nennt. Die optionalen Zeiger bleiben leer.
        let rc = unsafe { RegEnumKeyExW(hkey.0, 0, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
        // Nur „keiner mehr“ heißt leer. Jeder andere Fehler behandeln wir wie Unterschlüssel, also nichts löschen.
        rc != ERROR_NO_MORE_ITEMS
    }

    fn read_value(hkey: &Hkey, name: &str) -> Result<SavedValue, String> {
        let wide_name = wide(name);
        let mut kind = REG_VALUE_TYPE(0);
        let mut len = 0u32;
        // SAFETY: ohne Datenpuffer fragt Windows nur Typ und Länge ab.
        let rc = unsafe {
            RegQueryValueExW(hkey.0, PCWSTR(wide_name.as_ptr()), None, Some(&mut kind), None, Some(&mut len))
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("Wert {name} nicht lesbar ({})", rc.0));
        }
        let mut data = vec![0u8; len as usize];
        let mut got = len;
        // SAFETY: data hat genau die Länge, die Windows eben genannt hat.
        let rc = unsafe {
            RegQueryValueExW(
                hkey.0,
                PCWSTR(wide_name.as_ptr()),
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut got),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("Wert {name} nicht lesbar ({})", rc.0));
        }
        data.truncate(got as usize);
        Ok(SavedValue { name: name.to_owned(), kind: kind.0, data })
    }

    /// Alle Werte eines Schlüssels. Ein Wert, der nicht in den Puffer passt, bricht ab: Dann gäbe es keine Sicherung.
    fn read_all(hkey: &Hkey) -> Result<Vec<SavedValue>, String> {
        let mut out = Vec::new();
        let mut data = vec![0u8; 64 * 1024];
        for index in 0..u32::MAX {
            let mut name = [0u16; 16_384];
            let mut name_len = name.len() as u32;
            let mut kind = 0u32;
            let mut data_len = data.len() as u32;
            // SAFETY: alle Zeiger zeigen auf Speicher, dessen Länge im zugehörigen Zähler steht.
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
                return Ok(out);
            }
            if rc == ERROR_MORE_DATA {
                return Err("ein Wert ist zu groß zum Sichern".to_owned());
            }
            if rc != ERROR_SUCCESS {
                return Err(format!("Werte nicht lesbar ({})", rc.0));
            }
            out.push(SavedValue {
                name: String::from_utf16_lossy(&name[..name_len as usize]),
                kind,
                data: data[..data_len as usize].to_vec(),
            });
        }
        Ok(out)
    }

    pub(crate) fn delete_value(key: &str, name: &str) -> Result<(), String> {
        let hkey = open(key, KEY_SET_VALUE)?;
        let wide_name = wide(name);
        // SAFETY: wide_name ist nullterminiert und lebt während des Aufrufs.
        let rc = unsafe { RegDeleteValueW(hkey.0, PCWSTR(wide_name.as_ptr())) };
        if rc == ERROR_SUCCESS { Ok(()) } else { Err(format!("Wert {name} nicht gelöscht ({})", rc.0)) }
    }

    /// Löscht den Schlüssel. Windows verweigert es ohne Unterschlüssel nicht, deshalb prüft `snapshot` vorher.
    pub(crate) fn delete_key(key: &str) -> Result<(), String> {
        let (root, path) = split(key)?;
        let wide_path = wide(path);
        // SAFETY: wide_path ist nullterminiert und lebt während des Aufrufs.
        let rc = unsafe { RegDeleteKeyW(root, PCWSTR(wide_path.as_ptr())) };
        if rc == ERROR_SUCCESS { Ok(()) } else { Err(format!("{key} nicht gelöscht ({})", rc.0)) }
    }

    /// Legt den Schlüssel wieder an und schreibt die gesicherten Werte mit Typ und Daten zurück.
    pub(crate) fn restore(key: &str, values: &[SavedValue]) -> Result<(), String> {
        let (root, path) = split(key)?;
        let wide_path = wide(path);
        let mut out = HKEY::default();
        // SAFETY: wide_path ist nullterminiert. out ist gültiger Speicher für den neuen Griff.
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
        if rc != ERROR_SUCCESS {
            return Err(format!("{key} nicht angelegt ({})", rc.0));
        }
        let hkey = Hkey(out);
        for value in values {
            let wide_name = wide(&value.name);
            // SAFETY: wide_name ist nullterminiert, data lebt während des Aufrufs.
            let rc = unsafe {
                RegSetValueExW(
                    hkey.0,
                    PCWSTR(wide_name.as_ptr()),
                    None,
                    REG_VALUE_TYPE(value.kind),
                    Some(value.data.as_slice()),
                )
            };
            if rc != ERROR_SUCCESS {
                return Err(format!("Wert {} nicht zurückgeholt ({})", value.name, rc.0));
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

    fn run_value(key: &str) -> Change {
        Change::RegValue { key: key.to_owned(), name: "App".to_owned() }
    }

    #[test]
    fn only_autostart_app_paths_and_services_are_allowed() {
        let run = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        assert!(allowed(&run_value(run)).is_ok());
        assert!(allowed(&run_value(r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run")).is_ok());
        let app_path = r"HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\tool.exe";
        assert!(allowed(&Change::RegKey { key: app_path.to_owned() }).is_ok());
        let service = r"HKLM\SYSTEM\CurrentControlSet\Services\Old";
        assert!(allowed(&Change::RegKey { key: service.to_owned() }).is_ok());
    }

    #[test]
    fn everything_else_is_refused() {
        let test_branch = r"HKCU\Software\The Cleaner Test\x";
        assert!(allowed(&run_value(test_branch)).is_err());
        assert!(allowed(&run_value(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Sub")).is_err());
        let empty_name = Change::RegValue {
            key: r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run".to_owned(),
            name: String::new(),
        };
        assert!(allowed(&empty_name).is_err(), "der Standardwert ist nie ein Fund");
        let deeper = r"HKLM\SYSTEM\CurrentControlSet\Services\Old\Parameters";
        assert!(allowed(&Change::RegKey { key: deeper.to_owned() }).is_err(), "Unterschlüssel nie");
        let windows = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer";
        assert!(allowed(&Change::RegKey { key: windows.to_owned() }).is_err());
    }
}
