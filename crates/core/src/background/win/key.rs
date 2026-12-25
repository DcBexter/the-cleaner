//! Reads the registry. Nothing here can write.

use std::char::DecodeUtf16Error;
use std::ffi::c_void;
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_ROUTINE_FLAGS, REG_SZ, RRF_NOEXPAND,
    RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RegCloseKey,
    RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW,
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

    /// All values that are texts. What comes back is read together with the name: a program can write names that no
    /// other call finds again, and hide its entry like this.
    pub(super) fn values(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let mut name = vec![0u16; 16_384];
        let mut data = vec![0u8; 4096];
        let mut index = 0;
        loop {
            let (mut len, mut size) = (name.len() as u32, data.len() as u32);
            let mut kind = 0;
            // SAFETY: `name` and `data` have the lengths in `len` and `size`, `kind` is valid memory for the result.
            let rc = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut len,
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut size),
                )
            };
            if rc == ERROR_MORE_DATA && data.len() < 1 << 24 {
                data.resize((size as usize).max(data.len() * 2), 0);
                continue;
            }
            // The end, or an error that would come again with every index.
            if rc != ERROR_SUCCESS {
                return out;
            }
            index += 1;
            if [REG_SZ.0, REG_EXPAND_SZ.0].contains(&kind) {
                let text = texts_in(&data[..size as usize]).into_iter().next();
                out.extend(text.map(|text| Value::new(&name[..len as usize], text)));
            }
        }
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
        self.read(name, kinds).map(|data| texts_in(&data))
    }
}

fn texts_in(data: &[u8]) -> Vec<String> {
    let units: Vec<u16> = data.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    units.split(|unit| *unit == 0).filter(|text| !text.is_empty()).map(String::from_utf16_lossy).collect()
}

pub(super) struct Value {
    pub name: String,
    /// The name is written as it is. Otherwise it has parts that are no text, and nobody finds the value by it.
    pub exact: bool,
    pub text: String,
}

impl Value {
    fn new(name: &[u16], text: String) -> Self {
        match String::from_utf16(name).ok().filter(|name| !name.contains('\0')) {
            Some(name) => Self { name, exact: true, text },
            None => {
                let part = |unit: Result<char, DecodeUtf16Error>| match unit {
                    Ok('\0') => "\\u{0}".to_owned(),
                    Ok(one) => one.to_string(),
                    Err(odd) => format!("\\u{{{:x}}}", odd.unpaired_surrogate()),
                };
                Self { name: char::decode_utf16(name.iter().copied()).map(part).collect(), exact: false, text }
            }
        }
    }
}

/// A text of an app from the store, which may be kept in its package: `ms-resource:Name`. `full` is the name of the
/// package.
pub(super) fn packaged(full: &str, text: &str) -> Option<String> {
    let Some(rest) = text.strip_prefix("ms-resource:") else { return Some(text.to_owned()) };
    let name = full.split('_').next()?;
    let place = if rest.starts_with("//") {
        text.to_owned()
    } else if rest.contains('/') {
        format!("ms-resource://{name}/{}", rest.trim_start_matches('/'))
    } else {
        format!("ms-resource://{name}/resources/{rest}")
    };
    kept(&format!("@{{{full}?{place}}}"))
}

/// Reads a text that Windows keeps elsewhere: `@C:\x.dll,-100` or `@{package?ms-resource://…}`. Windows opens whatever
/// stands there, also on another computer, and signs in to it. So a file has to be checked before, `Parts::resolved`
/// does that. For a package this does: it must be the name of one, not the path of a file.
pub(super) fn kept(text: &str) -> Option<String> {
    if let Some(package) = text.strip_prefix("@{") {
        let (package, place) = package.split_once('?')?;
        let plain = package.chars().all(|c| c.is_ascii_alphanumeric() || "._-~".contains(c));
        if !plain || !place.starts_with("ms-resource:") {
            return None;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_is_no_text_does_not_hide_a_value() {
        let odd = Value::new(&[0xD800, u16::from(b'b')], "x.exe".into());
        assert_eq!((odd.name.as_str(), odd.exact, odd.text.as_str()), (r"\u{d800}b", false, "x.exe"));
        let hidden = Value::new(&[u16::from(b'a'), 0, u16::from(b'b')], String::new());
        assert_eq!((hidden.name.as_str(), hidden.exact), (r"a\u{0}b", false));
        let plain: Vec<u16> = "Größe 😀".encode_utf16().collect();
        assert!(Value::new(&plain, String::new()).exact);
        let run = Key::open(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion").unwrap().values();
        assert!(run.iter().any(|value| value.name == "SystemRoot" && value.exact && value.text.contains('\\')));
    }

    #[test]
    fn a_package_is_a_name_and_no_path() {
        for text in
            [r"@{\\192.0.2.1\x\resources.pri?ms-resource://a/b}", "@{C:/x.pri?ms-resource://a/b}", "@{a?b}", "@{a"]
        {
            assert_eq!(kept(text), None, "{text}");
        }
    }
}
