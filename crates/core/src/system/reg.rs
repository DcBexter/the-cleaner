//! Reads the registry and nothing else. Keys are written like in `Change`: `HKLM\…` and `HKCU\…`.
// Area verwaist has the same small reader with the same names. Once both are on main, this file goes.

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_ROUTINE_FLAGS, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::core::{PCWSTR, PWSTR};

/// An open key, closed when it goes out of scope.
pub(crate) struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle comes from RegOpenKeyExW and is closed only here.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    /// `None` when the key does not exist or may not be read.
    pub(crate) fn open(key: &str) -> Option<Self> {
        let (hive, path) = key.split_once('\\')?;
        Self::below(if hive == "HKLM" { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }, path)
    }

    pub(crate) fn child(&self, path: &str) -> Option<Self> {
        Self::below(self.0, path)
    }

    fn below(parent: HKEY, path: &str) -> Option<Self> {
        let path = wide(path);
        let mut key = HKEY::default();
        // SAFETY: `path` ends with zero and lives during the call, `key` is valid memory for the result.
        let rc = unsafe { RegOpenKeyExW(parent, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) };
        (rc == ERROR_SUCCESS).then_some(Self(key))
    }

    /// For calls that want the key itself. It stays open as long as `self` lives.
    pub(crate) fn raw(&self) -> HKEY {
        self.0
    }

    /// The names of all keys below.
    pub(crate) fn names(&self) -> Vec<String> {
        let mut names = Vec::new();
        // Longer names than 255 characters do not exist.
        let mut buffer = [0u16; 256];
        for index in 0.. {
            let mut len = buffer.len() as u32;
            // SAFETY: `buffer` is passed with its length, and the key is open.
            let rc = unsafe {
                RegEnumKeyExW(self.0, index, Some(PWSTR(buffer.as_mut_ptr())), &mut len, None, None, None, None)
            };
            if rc != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buffer[..len as usize]));
        }
        names
    }

    pub(crate) fn number(&self, name: &str) -> Option<u32> {
        let mut data = [0; 4];
        (self.read(name, RRF_RT_REG_DWORD, &mut data)? == 4).then_some(u32::from_le_bytes(data))
    }

    /// The value without a name is `""`.
    pub(crate) fn text(&self, name: &str) -> Option<String> {
        let mut data = [0; 4096];
        let len = self.read(name, RRF_RT_REG_SZ, &mut data)?;
        let units = data.get(..len)?.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair));
        Some(String::from_utf16_lossy(&units.take_while(|unit| *unit != 0).collect::<Vec<_>>()))
    }

    /// Fills `into` and says how many bytes were written.
    fn read(&self, name: &str, kind: REG_ROUTINE_FLAGS, into: &mut [u8]) -> Option<usize> {
        let name = wide(name);
        let mut len = into.len() as u32;
        let data = Some(into.as_mut_ptr().cast());
        // SAFETY: `name` ends with zero, `into` is passed with its length.
        let rc = unsafe { RegGetValueW(self.0, None, PCWSTR(name.as_ptr()), kind, None, data, Some(&mut len)) };
        (rc == ERROR_SUCCESS).then_some(len as usize)
    }
}

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_keys_are_read() {
        let version = Key::open(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion").unwrap();
        assert!(version.text("ProductName").is_some_and(|name| name.starts_with("Windows")));
        assert_eq!(version.number("CurrentMajorVersionNumber"), Some(10));
        assert_eq!(version.number("surely not here"), None);
        assert_eq!(version.number("ProductName"), None, "a text is no number");
        assert!(!version.names().is_empty());
        assert!(version.child("surely not here").is_none());
        assert!(Key::open(r"HKLM\SOFTWARE\Surely not here").is_none());
    }
}
