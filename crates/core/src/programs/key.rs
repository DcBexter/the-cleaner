//! Reads the registry and nothing else. Keys are written like in `Change`: `HKLM\…` and `HKCU\…`.
// The areas verwaist and regeln have small readers of their own. This one can do all they need: whoever comes second to
// main keeps it and drops the others.

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, FILETIME,
    WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW,
};
use windows::core::{PCWSTR, PWSTR};

/// Windows did not let us look. That is not the same as "not there".
#[derive(Debug, PartialEq, Eq)]
pub struct Unreadable;

/// An open key, closed when it goes out of scope.
pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle comes from RegOpenKeyExW and is closed only here. An error changes nothing any more.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    /// `None` when there is no such key. For those who conclude something from that.
    pub fn look(key: &str) -> Result<Option<Self>, Unreadable> {
        let Some((hive, path)) = key.split_once('\\') else { return Ok(None) };
        open(if hive == "HKLM" { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }, path)
    }

    /// `None` also when it may not be read.
    pub fn open(key: &str) -> Option<Self> {
        Self::look(key).ok().flatten()
    }

    pub fn child(&self, name: &str) -> Result<Option<Self>, Unreadable> {
        open(self.0, name)
    }

    /// The names of all keys below, all or none.
    pub fn names(&self) -> Result<Vec<String>, Unreadable> {
        let mut names = Vec::new();
        // A name has at most 255 characters.
        let mut buf = [0u16; 256];
        for index in 0.. {
            let mut len = buf.len() as u32;
            // SAFETY: `buf` has the length in `len`. The optional pointers stay empty.
            let rc = unsafe {
                RegEnumKeyExW(self.0, index, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None)
            };
            match rc {
                ERROR_SUCCESS => names.push(String::from_utf16_lossy(&buf[..len as usize])),
                ERROR_NO_MORE_ITEMS => break,
                _ => return Err(Unreadable),
            }
        }
        Ok(names)
    }

    /// The names and texts of all values that are texts. One that is too large to be a path is left out.
    pub fn texts(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        // A name has at most 16,383 characters.
        let mut name = vec![0u16; 16_384];
        let mut data = vec![0u8; 64 * 1024];
        for index in 0.. {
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
            if rc == ERROR_MORE_DATA {
                continue;
            }
            if rc != ERROR_SUCCESS {
                break;
            }
            if let Some(text) = text_of(REG_VALUE_TYPE(kind), &data[..data_len as usize]) {
                out.push((String::from_utf16_lossy(&name[..name_len as usize]), text));
            }
        }
        out
    }

    /// A text that is not empty, without spaces around it.
    pub fn text(&self, name: &str) -> Option<String> {
        let (kind, data) = self.value(name)?;
        let text = text_of(kind, &data)?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    pub fn number(&self, name: &str) -> Option<u32> {
        let (kind, data) = self.value(name)?;
        (kind == REG_DWORD).then(|| Some(u32::from_le_bytes(data.try_into().ok()?)))?
    }

    /// The raw data of a value, whatever its type.
    pub fn bytes(&self, name: &str) -> Option<Vec<u8>> {
        self.value(name).map(|(_, data)| data)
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

    fn value(&self, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
        let name = wide(name);
        let mut kind = REG_VALUE_TYPE(0);
        // Most are short. So usually one call is enough.
        let mut data = vec![0u8; 512];
        loop {
            let mut len = data.len() as u32;
            let (kind_out, data_out) = (Some(&raw mut kind), Some(data.as_mut_ptr()));
            // SAFETY: `name` ends with zero, `data` has the length in `len`.
            let rc: WIN32_ERROR =
                unsafe { RegQueryValueExW(self.0, PCWSTR(name.as_ptr()), None, kind_out, data_out, Some(&mut len)) };
            if rc == ERROR_SUCCESS {
                data.truncate(len as usize);
                return Some((kind, data));
            }
            if rc != ERROR_MORE_DATA || len as usize <= data.len() {
                return None;
            }
            data.resize(len as usize, 0);
        }
    }
}

fn open(root: HKEY, path: &str) -> Result<Option<Key>, Unreadable> {
    let path = wide(path);
    let mut key = HKEY::default();
    // SAFETY: `path` ends with zero and lives during the call, `key` is valid memory for the result.
    let rc = unsafe { RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) };
    match rc {
        ERROR_SUCCESS => Ok(Some(Key(key))),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        _ => Err(Unreadable),
    }
}

/// The text of a value, `None` for other types. Windows does not promise the zero at the end.
fn text_of(kind: REG_VALUE_TYPE, data: &[u8]) -> Option<String> {
    if kind != REG_SZ && kind != REG_EXPAND_SZ {
        return None;
    }
    let units: Vec<u16> = data.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

fn wide(text: &str) -> Vec<u16> {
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
        assert!(!windows.names().unwrap().is_empty());
        assert!(windows.written().is_some_and(|time| time > 1_400_000_000));
        assert!(windows.child("Surely Not Here").unwrap().is_none());
        assert!(Key::look(r"HKCU\Surely Not Here").unwrap().is_none());
    }

    /// Nobody but Windows itself may look in there, not even an administrator.
    #[test]
    fn what_may_not_be_read_is_not_taken_for_missing() {
        assert!(Key::look(r"HKLM\SECURITY\Policy").is_err() && Key::open(r"HKLM\SECURITY\Policy").is_none());
    }
}
