//! Texts that Windows keeps elsewhere, and names that are no text.

use crate::key::wide;
use std::char::DecodeUtf16Error;
use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::core::PCWSTR;

/// The name of a value, and whether it is written as it is. Otherwise it has parts that are no text, and nobody finds the
/// value by it.
pub(super) fn name_of(units: &[u16]) -> (String, bool) {
    if let Some(name) = String::from_utf16(units).ok().filter(|name| !name.contains('\0')) {
        return (name, true);
    }
    let part = |unit: Result<char, DecodeUtf16Error>| match unit {
        Ok('\0') => "\\u{0}".to_owned(),
        Ok(one) => one.to_string(),
        Err(odd) => format!("\\u{{{:x}}}", odd.unpaired_surrogate()),
    };
    (char::decode_utf16(units.iter().copied()).map(part).collect(), false)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_is_no_text_is_still_shown() {
        assert_eq!(name_of(&[0xD800, u16::from(b'b')]), (r"\u{d800}b".into(), false));
        assert_eq!(name_of(&[u16::from(b'a'), 0, u16::from(b'b')]), (r"a\u{0}b".into(), false));
        let plain: Vec<u16> = "Größe 😀".encode_utf16().collect();
        assert!(name_of(&plain).1);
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
