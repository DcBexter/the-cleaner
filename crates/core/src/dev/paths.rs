//! Places from the data of this area: variables and placeholders. Reads only.

use crate::context::Context;
use crate::finding::wildcard;
use std::fs;
use std::path::{Path, PathBuf};

/// The folders and files there are for a place like `%APPDATA%/x/*`, `~/x/*` or `$XDG_DATA_HOME/x`. A place of the other
/// system, or with a variable that is not set, leads nowhere.
pub(super) fn expand(cx: &Context, raw: &str) -> Vec<PathBuf> {
    let start = |rest: &str| (rest.to_owned(), String::new());
    let (base, rest) = if cfg!(windows) {
        let Some((name, rest)) = raw.strip_prefix('%').and_then(|r| r.split_once('%')) else { return Vec::new() };
        let Some(value) = cx.var(name) else { return Vec::new() };
        // A drive alone (`C:`) would mean the current folder on it.
        (if value.ends_with(':') { value + "\\" } else { value }, rest.to_owned())
    } else if let Some(rest) = raw.strip_prefix('~') {
        let Some(home) = cx.var("HOME") else { return Vec::new() };
        (home, rest.to_owned())
    } else if let Some(tail) = raw.strip_prefix('$') {
        let (name, rest) = tail.split_once('/').unwrap_or((tail, ""));
        let usual = match name {
            "XDG_CACHE_HOME" => Some("/.cache"),
            "XDG_CONFIG_HOME" => Some("/.config"),
            "XDG_DATA_HOME" => Some("/.local/share"),
            _ => None,
        };
        let value = cx.var(name).or_else(|| Some(cx.var("HOME")? + usual?));
        let Some(value) = value else { return Vec::new() };
        (value, rest.to_owned())
    } else if raw.starts_with('/') {
        start(raw)
    } else {
        return Vec::new();
    };
    let base = PathBuf::from(base);
    if base.is_absolute() { below(cx, &base, &rest) } else { Vec::new() }
}

/// What there is below `base` for `a/*/b`. The last part may be a file or a link, the others only plain folders.
pub(super) fn below(cx: &Context, base: &Path, rest: &str) -> Vec<PathBuf> {
    let mut here = vec![base.to_path_buf()];
    for part in rest.split('/').filter(|part| !part.is_empty()) {
        here = if part.contains('*') {
            here.iter()
                .flat_map(|folder| {
                    let listing = cx.listing(folder);
                    let hits = listing.iter().filter(|e| wildcard(part, &e.name.to_string_lossy()));
                    hits.map(|e| folder.join(&e.name)).collect::<Vec<_>>()
                })
                .collect()
        } else {
            here.into_iter().map(|folder| folder.join(part)).collect()
        };
    }
    here.retain(|path| fs::symlink_metadata(path).is_ok());
    here
}

/// A folder itself, not a link to one.
pub(super) fn is_plain_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// For comparing: lower case on Windows, always with `/`, without the prefix `\\?\`.
pub(super) fn key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        let text = text.replace('\\', "/").to_lowercase();
        text.strip_prefix("//?/").unwrap_or(&text).trim_end_matches('/').to_owned()
    } else {
        text.trim_end_matches('/').to_owned()
    }
}

/// Is `path` the folder itself or below it? Both from [`key`].
pub(super) fn is_in(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// A small text file of somebody else. Nothing when it is missing, larger than 4 MB or not a file.
pub(super) fn read(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
        return None;
    }
    Some(String::from_utf8_lossy(&fs::read(path).ok()?).into_owned())
}
