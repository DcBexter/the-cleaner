//! Reads single values and the names of subkeys in `HKEY_LOCAL_MACHINE`. Never writes.

use std::ffi::c_void;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_ROUTINE_FLAGS, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
    RegGetValueW, RegOpenKeyExW,
};
use windows::core::{PCWSTR, PWSTR};

pub(crate) struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle comes from RegOpenKeyExW and is closed only here.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    /// `None` when the key does not exist or may not be read.
    pub(crate) fn open(path: &str) -> Option<Self> {
        let path = wide(path);
        let mut key = HKEY::default();
        // SAFETY: `path` ends with zero and lives during the call, `key` is valid memory for the result.
        let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) };
        (rc == ERROR_SUCCESS).then_some(Self(key))
    }

    /// For calls that want the key itself. It stays open as long as `self` lives.
    pub(crate) fn raw(&self) -> HKEY {
        self.0
    }

    pub(crate) fn subkeys(&self) -> Vec<String> {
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

    /// A number in this key, or in a subkey of it. `""` is the key itself.
    pub(crate) fn number(&self, subkey: &str, name: &str) -> Option<u32> {
        let mut value = 0u32;
        let bytes = self.get(subkey, name, RRF_RT_REG_DWORD, (&raw mut value).cast(), 4)?;
        (bytes == 4).then_some(value)
    }

    pub(crate) fn text(&self, subkey: &str, name: &str) -> Option<String> {
        let mut buffer = [0u16; 2048];
        let size = size_of_val(&buffer) as u32;
        let bytes = self.get(subkey, name, RRF_RT_REG_SZ, buffer.as_mut_ptr().cast(), size)?;
        let units = &buffer[..bytes as usize / 2];
        Some(String::from_utf16_lossy(units.split(|unit| *unit == 0).next().unwrap_or_default()))
    }

    /// Fills `into`, which must be valid for `size` bytes, and says how many were written.
    fn get(&self, subkey: &str, name: &str, kind: REG_ROUTINE_FLAGS, into: *mut c_void, size: u32) -> Option<u32> {
        let (subkey, name) = (wide(subkey), wide(name));
        let mut size = size;
        // SAFETY: both texts end with zero, the two callers above pass a buffer with its own size.
        let rc = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(name.as_ptr()),
                kind,
                None,
                Some(into),
                Some(&mut size),
            )
        };
        (rc == ERROR_SUCCESS).then_some(size)
    }
}

/// A number in `HKEY_LOCAL_MACHINE`.
pub(crate) fn number(path: &str, name: &str) -> Option<u32> {
    Key::open(path)?.number("", name)
}

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_subkeys_are_read() {
        let version = Key::open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").unwrap();
        assert!(version.text("", "ProductName").is_some_and(|name| name.starts_with("Windows")));
        assert_eq!(version.number("", "CurrentMajorVersionNumber"), Some(10));
        assert_eq!(version.number("", "surely not here"), None);
        assert_eq!(version.number("", "ProductName"), None, "a text is no number");
        assert!(!version.subkeys().is_empty());
        assert!(Key::open(r"SOFTWARE\Surely not here").is_none());
    }
}
