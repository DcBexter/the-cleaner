//! Places from the data of this area: variables and placeholders. Reads only.

use crate::context::Context;
use crate::finding::wildcard;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The folders and files there are for a place like `%APPDATA%/x/*`, `~/x/*` or `$XDG_DATA_HOME/x`. A place of the other
/// system, or with a variable that is not set, leads nowhere. `x.json#key > a/*` reads a folder from a file first.
pub(super) fn expand(cx: &Context, raw: &str) -> Vec<PathBuf> {
    if let Some((file, rest)) = raw.split_once(" > ") {
        let (file, wanted) = file.split_once('#').unwrap_or((file, ""));
        let texts = expand(cx, file).into_iter().filter_map(|file| Some((read(&file).ok()?, file)));
        let named = texts.flat_map(|(text, file)| super::pins::values(&text, is_toml(&file), Some(wanted)));
        let folders = named.map(PathBuf::from).filter(|folder| is_local(folder));
        return folders.flat_map(|folder| below(cx, &folder, rest)).collect();
    }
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

/// A small text file of somebody else. `NotFound` when there is no such file. Any other error means that there is one,
/// and nobody knows what it says.
pub(super) fn read(path: &Path) -> io::Result<String> {
    let meta = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta,
        Err(e) if e.kind() != io::ErrorKind::NotADirectory => return Err(e),
        _ => return Err(io::ErrorKind::NotFound.into()),
    };
    if meta.len() > 4 * 1024 * 1024 {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
}

/// A text in the registry. Keys are written `HKCU\…`.
#[cfg(windows)]
pub(super) fn registry_text(key: &str, name: &str) -> Option<String> {
    let data = crate::sweep::registry::value(key, name).ok()??.data;
    Some(utf16(&data)).filter(|text| !text.is_empty())
}

#[cfg(windows)]
pub(super) fn utf16(data: &[u8]) -> String {
    let wide: Vec<u16> = data.as_chunks().0.iter().map(|two| u16::from_le_bytes(*two)).collect();
    String::from_utf16_lossy(&wide).trim_end_matches('\0').to_owned()
}

pub(super) fn is_toml(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "toml" || e == "prototools")
        || path.file_name().is_some_and(|name| name == ".prototools")
}

/// May a path be opened that somebody else wrote into a file? Only on a drive of this computer. A server may take long
/// to answer, and Windows would tell it the name and a proof of the password of this user.
pub(super) fn is_local(path: &Path) -> bool {
    let path = without_dots(path);
    path.is_absolute() && of_this_computer(&path)
}

/// Takes `..` out of a path without asking anybody.
pub(super) fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        if part == Component::ParentDir {
            plain.pop();
        } else {
            plain.push(part);
        }
    }
    plain
}

#[cfg(windows)]
fn of_this_computer(path: &Path) -> bool {
    use std::path::Prefix::{Disk, VerbatimDisk};
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::core::HSTRING;
    let Some(Component::Prefix(prefix)) = path.components().next() else { return false };
    let (Disk(letter) | VerbatimDisk(letter)) = prefix.kind() else { return false };
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: the text lives during the call and ends with NUL. Only the kind of the letter is asked, not the drive.
    unsafe { GetDriveTypeW(&HSTRING::from(format!("{}:\\", char::from(letter)))) == DRIVE_FIXED }
}

#[cfg(not(windows))]
fn of_this_computer(path: &Path) -> bool {
    !servers(&fs::read_to_string("/proc/self/mounts").unwrap_or_default()).iter().any(|place| path.starts_with(place))
}

/// Where servers are mounted, or would be as soon as somebody looks (`autofs`).
#[cfg_attr(windows, allow(dead_code, reason = "Linux only, but tested everywhere"))]
fn servers(table: &str) -> Vec<PathBuf> {
    let far = ["nfs", "nfs4", "cifs", "smb3", "9p", "autofs", "afs", "ceph", "fuse.sshfs", "fuse.glusterfs", "davfs"];
    mounts(table).filter(|(_, _, system)| far.contains(system)).map(|(_, place, _)| place).collect()
}

/// Source, place and file system of every line in `/proc/self/mounts`
#[cfg_attr(windows, allow(dead_code, reason = "Linux only, but tested everywhere"))]
pub(super) fn mounts(table: &str) -> impl Iterator<Item = (&str, PathBuf, &str)> {
    table.lines().filter_map(|line| {
        let mut fields = line.split(' ');
        let (source, place, system) = (fields.next()?, fields.next()?, fields.next()?);
        let place = place.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
        Some((source, place.into(), system))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::test::{folder, plant};

    #[test]
    fn a_missing_file_is_told_from_one_nobody_can_read() {
        let (_dir, root) = folder();
        plant(&root, "small", "20");
        plant(&root, "large", &"x".repeat(5 << 20));
        assert_eq!(read(&root.join("small")).unwrap(), "20");
        assert_eq!(read(&root.join("none")).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(read(&root).unwrap_err().kind(), io::ErrorKind::NotFound, "a folder");
        assert_ne!(read(&root.join("large")).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn servers_are_never_asked() {
        let (_dir, root) = folder();
        assert!(is_local(&root) && is_local(&root.join("../x")));
        assert!(!is_local(Path::new("x")));
        for far in ["//server/share/x", r"\\server\share", r"\\?\UNC\server\share", r"\\.\pipe\x"] {
            assert!(!cfg!(windows) || !is_local(Path::new(far)) && !is_local(&root.join(far)), "{far}");
        }
        let table = "/dev/sda2 / ext4 rw 0 0\nnas:/x /mnt/my\\040nas nfs4 rw 0 0\nmap /net autofs rw 0 0";
        assert_eq!(servers(table), ["/mnt/my nas", "/net"].map(PathBuf::from));
    }

    #[test]
    fn a_file_can_name_the_folder() {
        let (_dir, root) = folder();
        plant(&root, "x/2022.3.1f1/Editor/Unity", "");
        let place = root.join("x").display().to_string().replace('\\', "\\\\");
        plant(&root, "hub/second.json", &format!("\"{place}\""));
        let cx = Context::fake(&[("HOME", root.to_str().unwrap()), ("USERPROFILE", root.to_str().unwrap())], &[]);
        let home = if cfg!(windows) { "%USERPROFILE%" } else { "~" };
        assert_eq!(expand(&cx, &format!("{home}/hub/second.json# > *")), [root.join("x/2022.3.1f1")]);
    }
}
