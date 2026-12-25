//! Reads the registry and nothing else. Keys are written like in `Change`: `HKLM\…`, `HKCU\…`.

use crate::finding::RegData;
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_NAME, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, FILETIME,
    WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_READ, REG_DWORD, REG_EXPAND_SZ,
    REG_MULTI_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW,
    RegQueryValueExW,
};
use windows::core::{PCWSTR, PWSTR};

/// An open key, closed when it goes out of scope.
pub struct Key(HKEY);

// SAFETY: a handle to a key may be used by every thread. Only `drop` closes it.
unsafe impl Send for Key {}
// SAFETY: as above, and all calls here only read.
unsafe impl Sync for Key {}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle comes from RegOpenKeyExW and is closed only here. An error changes nothing any more.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    pub fn open(key: &str) -> Option<Self> {
        Self::try_open(key).ok()?
    }

    /// Like `open`, but tells "not there" (`Ok(None)`) from "may not be read".
    pub fn try_open(key: &str) -> Result<Option<Self>, WIN32_ERROR> {
        let Some((hive, path)) = key.split_once('\\') else { return Ok(None) };
        let root = match hive {
            "HKLM" => HKEY_LOCAL_MACHINE,
            "HKCU" => HKEY_CURRENT_USER,
            "HKCR" => HKEY_CLASSES_ROOT,
            "HKU" => HKEY_USERS,
            _ => return Ok(None),
        };
        if_there(open(root, path))
    }

    /// For calls that want the key itself. It stays open as long as `self` lives.
    pub fn raw(&self) -> HKEY {
        self.0
    }

    /// A key below this one. A path with several keys is fine.
    pub fn child(&self, path: &str) -> Option<Self> {
        open(self.0, path).ok()
    }

    /// Like `child`, but tells "not there" (`Ok(None)`) from "may not be read".
    pub fn try_child(&self, path: &str) -> Result<Option<Self>, WIN32_ERROR> {
        if_there(open(self.0, path))
    }

    /// The names of all keys below. An error ends the list: then there are fewer entries, never wrong ones.
    pub fn names(&self) -> Vec<String> {
        self.list().0
    }

    /// Like `names`, but only when it is the whole list and every name can be read.
    pub fn all_names(&self) -> Option<Vec<String>> {
        let (names, end) = self.list();
        (end == ERROR_NO_MORE_ITEMS).then_some(names)
    }

    /// The names, and why the list ended.
    fn list(&self) -> (Vec<String>, WIN32_ERROR) {
        let mut names = Vec::new();
        // A name has at most 255 characters.
        let mut buf = [0u16; 256];
        let (mut index, mut broken) = (0, false);
        loop {
            let mut len = buf.len() as u32;
            // SAFETY: `buf` has the length in `len`. The optional pointers stay empty.
            let rc = unsafe {
                RegEnumKeyExW(self.0, index, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None)
            };
            if rc != ERROR_SUCCESS {
                return (names, if broken { ERROR_INVALID_NAME } else { rc });
            }
            match String::from_utf16(&buf[..len as usize]) {
                Ok(name) => names.push(name),
                Err(_) => broken = true,
            }
            index += 1;
        }
    }

    /// All values with their names, the default one with an empty name.
    pub fn values(&self) -> Vec<(String, RegData)> {
        let named = |(name, data): (Vec<u16>, RegData)| Some((String::from_utf16(&name).ok()?, data));
        self.raw_values().into_iter().filter_map(named).collect()
    }

    /// The same with the names as they are written. A program can use one that is no text, no other call finds that
    /// again, and it could hide its entry like this.
    pub fn raw_values(&self) -> Vec<(Vec<u16>, RegData)> {
        let mut out = Vec::new();
        // A name has at most 16,383 characters.
        let mut name = vec![0u16; 16_384];
        let mut data = vec![0u8; 4096];
        let mut index = 0;
        loop {
            let (mut name_len, mut data_len, mut kind) = (name.len() as u32, data.len() as u32, 0);
            // SAFETY: every pointer has the length that stands in its counter.
            let rc = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if rc == ERROR_MORE_DATA && data.len() < 1 << 24 {
                data.resize((data_len as usize).max(data.len() * 2), 0);
                continue;
            }
            index += 1;
            match rc {
                ERROR_SUCCESS => {
                    let data = RegData { kind, data: data[..data_len as usize].to_vec() };
                    out.push((name[..name_len as usize].to_vec(), data));
                }
                // Too large even for that. The others are still worth it.
                ERROR_MORE_DATA => {}
                _ => return out,
            }
        }
    }

    /// The names and texts of all values that are texts.
    pub fn texts(&self) -> Vec<(String, String)> {
        self.values().into_iter().filter_map(|(name, data)| Some((name, text_of(&data)?))).collect()
    }

    /// One value. The default one has an empty name.
    pub fn value(&self, name: &str) -> Option<RegData> {
        self.try_value(name).ok()?
    }

    /// Like `value`, but tells "not there" (`Ok(None)`) from "cannot be read".
    pub fn try_value(&self, name: &str) -> Result<Option<RegData>, WIN32_ERROR> {
        let name = wide(name);
        let mut kind = REG_VALUE_TYPE(0);
        // Most are short. So usually one call is enough.
        let mut data = vec![0u8; 512];
        loop {
            let mut len = data.len() as u32;
            // SAFETY: `name` ends with zero, `data` has the length in `len`.
            let rc = unsafe {
                RegQueryValueExW(
                    self.0,
                    PCWSTR(name.as_ptr()),
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut len),
                )
            };
            if rc == ERROR_SUCCESS {
                data.truncate(len as usize);
                return Ok(Some(RegData { kind: kind.0, data }));
            }
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if rc != ERROR_MORE_DATA || len as usize <= data.len() {
                return Err(rc);
            }
            data.resize(len as usize, 0);
        }
    }

    /// A text that is not empty.
    pub fn text(&self, name: &str) -> Option<String> {
        text_of(&self.value(name)?).filter(|text| !text.trim().is_empty())
    }

    /// The lines of a value that holds several texts.
    pub fn lines(&self, name: &str) -> Vec<String> {
        let Some(value) = self.value(name).filter(|value| value.kind == REG_MULTI_SZ.0) else { return Vec::new() };
        let units: Vec<u16> = value.data.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        units.split(|unit| *unit == 0).filter(|line| !line.is_empty()).map(String::from_utf16_lossy).collect()
    }

    pub fn number(&self, name: &str) -> Option<u32> {
        let RegData { kind, data } = self.value(name)?;
        (kind == REG_DWORD.0).then(|| Some(u32::from_le_bytes(data.try_into().ok()?)))?
    }

    /// When a value in this key was last written, in Unix seconds.
    pub fn written(&self) -> Option<i64> {
        let mut time = FILETIME::default();
        // SAFETY: `time` is valid memory for the result, everything else stays empty.
        let rc = unsafe {
            RegQueryInfoKeyW(self.0, None, None, None, None, None, None, None, None, None, None, Some(&mut time))
        };
        // 100 nanoseconds since 1601
        let ticks = (i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime);
        (rc == ERROR_SUCCESS && ticks > 0).then(|| ticks / 10_000_000 - 11_644_473_600)
    }
}

fn if_there(key: Result<Key, WIN32_ERROR>) -> Result<Option<Key>, WIN32_ERROR> {
    match key {
        Ok(key) => Ok(Some(key)),
        Err(ERROR_FILE_NOT_FOUND) => Ok(None),
        Err(e) => Err(e),
    }
}

fn open(root: HKEY, path: &str) -> Result<Key, WIN32_ERROR> {
    let path = wide(path);
    let mut key = HKEY::default();
    // SAFETY: `path` ends with zero and lives during the call, `key` is valid memory for the result.
    match unsafe { RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) } {
        ERROR_SUCCESS => Ok(Key(key)),
        e => Err(e),
    }
}

/// Does Windows fill in the variables of this value? Only when its type says so, otherwise `%` is a letter.
pub fn has_variables(value: &RegData) -> bool {
    value.kind == REG_EXPAND_SZ.0
}

/// The text of a value, `None` for other types and for broken letters: a path with those would look missing, and
/// written back it would be another one. Windows does not promise the zero at the end.
pub fn text_of(value: &RegData) -> Option<String> {
    if value.kind != REG_SZ.0 && value.kind != REG_EXPAND_SZ.0 {
        return None;
    }
    let units: Vec<u16> = value.data.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
    String::from_utf16(&units[..end]).ok()
}

/// The same value with another text.
pub fn with_text(value: &RegData, text: &str) -> RegData {
    RegData { kind: value.kind, data: wide(text).into_iter().flat_map(u16::to_le_bytes).collect() }
}

/// For calls that want UTF-16 with a zero at the end.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only reads what every Windows has.
    #[test]
    fn the_registry_is_read() {
        let windows = Key::open(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion").unwrap();
        assert!(windows.text("SystemRoot").is_some_and(|root| root.contains(":\\")));
        assert!(windows.number("CurrentMajorVersionNumber").is_some_and(|version| version >= 10));
        assert!(windows.text("CurrentMajorVersionNumber").is_none(), "a number is no text");
        assert!(windows.texts().iter().any(|(name, _)| name == "SystemRoot"));
        assert!(windows.all_names().is_some_and(|names| !names.is_empty() && names == windows.names()));
        assert!(windows.try_value("Surely Not Here") == Ok(None));
        assert!(windows.child("Surely Not Here").is_none());
        assert!(windows.try_child("Surely Not Here").is_ok_and(|key| key.is_none()));
        assert!(windows.value("Surely Not Here").is_none());
        assert!(Key::open(r"HKCU\Surely Not Here").is_none());
        let service = Key::open(r"HKLM\SYSTEM\CurrentControlSet\Services\Dhcp").unwrap();
        assert!(service.lines("DependOnService").iter().any(|name| name.eq_ignore_ascii_case("afd")));
        assert!(service.lines("ImagePath").is_empty(), "a single text");
        assert!(Key::try_open(r"HKCU\Surely Not Here\At All").is_ok_and(|key| key.is_none()));
        assert!(Key::try_open(r"HKLM\SECURITY\Policy").is_err(), "only Windows itself may look in there");
        assert!(windows.written().is_some_and(|time| time > 1_400_000_000));
    }

    #[test]
    fn a_text_ends_at_the_first_zero_and_keeps_its_type() {
        let value = RegData { kind: 2, data: vec![b'a', 0, 0, 0, b'b', 0] };
        assert_eq!(text_of(&value).as_deref(), Some("a"));
        assert_eq!(with_text(&value, "x"), RegData { kind: 2, data: vec![b'x', 0, 0, 0] });
        assert_eq!(text_of(&RegData { kind: 1, data: vec![b'a', 0, 0, 0xD8] }), None, "half a letter");
        assert_eq!(text_of(&RegData { kind: 3, ..value }), None);
    }
}
