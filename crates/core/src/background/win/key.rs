//! Reads the registry. Nothing here can write.

use std::ffi::c_void;
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_ROUTINE_FLAGS, RRF_NOEXPAND, RRF_RT_REG_BINARY,
    RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
    RegEnumValueW, RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::core::{PCWSTR, PWSTR};

/// An open key, closed when it goes out of scope.
pub(super) struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle comes from RegOpenKeyExW and is closed only here.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    /// `HKCU\…` or `HKLM\…`. `None` when it is missing or may not be read.
    pub(super) fn open(path: &str) -> Option<Self> {
        let (hive, path) = path.split_once('\\')?;
        Self::below(if hive == "HKLM" { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }, path)
    }

    pub(super) fn sub(&self, path: &str) -> Option<Self> {
        Self::below(self.0, path)
    }

    fn below(parent: HKEY, path: &str) -> Option<Self> {
        let path = wide(path);
        let mut key = HKEY::default();
        // SAFETY: `path` ends with zero and lives during the call, `key` is valid memory for the result.
        let rc = unsafe { RegOpenKeyExW(parent, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) };
        (rc == ERROR_SUCCESS).then_some(Self(key))
    }

    pub(super) fn keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for index in 0.. {
            // The longest name of a key has 255 characters.
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            // SAFETY: `name` has the length in `len`. The optional pointers stay empty.
            let rc = unsafe {
                RegEnumKeyExW(self.0, index, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None)
            };
            // The end, or an error that would come again with every index.
            if rc != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        out
    }

    pub(super) fn value_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut name = vec![0u16; 16_384];
        for index in 0.. {
            let mut len = name.len() as u32;
            // SAFETY: `name` has the length in `len`. Type and data are not asked for.
            let rc = unsafe {
                RegEnumValueW(self.0, index, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None)
            };
            if rc != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        out
    }

    fn read(&self, name: &str, kinds: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
        let name = wide(name);
        let mut data = vec![0u8; 512];
        loop {
            let mut len = data.len() as u32;
            let into: *mut c_void = data.as_mut_ptr().cast();
            // SAFETY: `name` ends with zero, `data` has the length in `len`.
            let rc =
                unsafe { RegGetValueW(self.0, None, PCWSTR(name.as_ptr()), kinds, None, Some(into), Some(&mut len)) };
            if rc == ERROR_SUCCESS {
                data.truncate(len as usize);
                return Some(data);
            }
            // A value that grows while it is read is tried again, but nothing as large as this is of any use here.
            if rc != ERROR_MORE_DATA || data.len() > 1 << 20 {
                return None;
            }
            data.resize((len as usize).max(data.len() * 2), 0);
        }
    }

    pub(super) fn number(&self, name: &str) -> Option<u32> {
        self.read(name, RRF_RT_REG_DWORD)?.try_into().ok().map(u32::from_le_bytes)
    }

    pub(super) fn bytes(&self, name: &str) -> Option<Vec<u8>> {
        self.read(name, RRF_RT_REG_BINARY)
    }

    /// A text as it is stored, variables such as `%SystemRoot%` stay.
    pub(super) fn text(&self, name: &str) -> Option<String> {
        self.texts(name)?.into_iter().next()
    }

    /// All texts of a value that holds several.
    pub(super) fn texts(&self, name: &str) -> Option<Vec<String>> {
        let kinds = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_RT_REG_MULTI_SZ | RRF_NOEXPAND;
        let data = self.read(name, kinds)?;
        let units: Vec<u16> = data.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        Some(units.split(|unit| *unit == 0).filter(|t| !t.is_empty()).map(String::from_utf16_lossy).collect())
    }
}

/// Texts that Windows keeps elsewhere: `@C:\x.dll,-100` or `@{package?ms-resource://…}`. Anything else stays.
pub(super) fn resolved(text: &str) -> Option<String> {
    if !text.starts_with('@') {
        return Some(text.to_owned());
    }
    let source = wide(text);
    let mut out = [0u16; 2048];
    // SAFETY: `source` ends with zero, `out` is passed with its length. The call ends the text with zero.
    unsafe { SHLoadIndirectString(PCWSTR(source.as_ptr()), &mut out, None) }.ok()?;
    let end = out.iter().position(|unit| *unit == 0)?;
    Some(String::from_utf16_lossy(&out[..end])).filter(|text| !text.is_empty())
}

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
