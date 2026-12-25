//! Virtual disks of WSL, Docker and Podman under Windows. They grow by themselves but never shrink. How much is empty is
//! read from the file itself: its table of blocks and, for the explanation, the file system inside. Nothing is started,
//! and this also works while WSL runs.
//!
//! Format: https://learn.microsoft.com/openspecs/windows_protocols/ms-vhdx

use crate::context::Context;
use crate::finding::{Area, Finding, Part, Plan, Risk};
use crate::places;
use crate::sweep::registry;
use crate::text::t;
use std::fs;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW};
use windows::core::{PWSTR, w};

/// Less is not worth stopping everything for.
const WORTH: u64 = 512 * 1024 * 1024;
const MB: u64 = 1024 * 1024;

pub(super) fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    let mut seen = Vec::new();
    for (name, path) in distributions().into_iter().chain(docker(cx)) {
        let key = super::paths::key(&path);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        if let Some(finding) = offer(&name, &path) {
            found(finding);
        }
    }
}

fn offer(name: &str, path: &Path) -> Option<Finding> {
    let meta = fs::symlink_metadata(path).ok()?;
    const SPARSE: u32 = 0x200;
    // A sparse one gives back its space by itself.
    if !meta.is_file() || meta.file_attributes() & SPARSE != 0 {
        return None;
    }
    let disk = Disk::read(&mut File::open(path).ok()?).ok()?;
    let empty = meta.len().saturating_sub(disk.full);
    if empty < WORTH {
        return None;
    }
    let gb = |bytes: u64| (bytes as f64 / 1e9 * 10.0).round() / 10.0;
    let (file, inside) = (gb(meta.len()), gb(disk.used.unwrap_or(disk.full)));
    let id = format!("image:{}", super::paths::key(path));
    let mut finding = Finding::new(
        &id,
        Area::Developer,
        Risk::Costs,
        t(&format!("{name}: virtuelle Festplatte verkleinern"), &format!("{name}: shrink the virtual disk")),
        t(
            &format!(
                "Die Datei ist {} GB groß, innen belegt sind {} GB. Von selbst wird sie nie kleiner.",
                comma(file),
                comma(inside)
            ),
            &format!("The file takes {file} GB, inside {inside} GB are used. It never shrinks by itself."),
        ),
        t(
            "Ihre Daten bleiben. Beenden Sie vorher Docker und WSL („wsl --shutdown“), sonst geschieht nichts. Es dauert \
             Minuten, und währenddessen darf der Computer nicht ausgehen.",
            "Your data stays. Close Docker and WSL first (“wsl --shutdown”), otherwise nothing happens. It takes minutes, \
             and the computer must not be switched off meanwhile.",
        ),
        Plan::Shrink(path.to_owned()),
    );
    // Windows lets everybody do this who may write the file.
    finding.admin = places::needs_admin(path);
    finding.busy = vec!["vmmemWSL".into(), "com.docker.backend".into()];
    finding.source = Some("https://learn.microsoft.com/windows/wsl/disk-space".to_owned());
    Some(finding.measured(empty, 1, vec![Part { name: path.display().to_string(), bytes: empty }]))
}

/// As it is written in German.
fn comma(number: f64) -> String {
    number.to_string().replace('.', ",")
}

/// What WSL knows, Podman and Rancher included: every distribution has a key with its folder.
fn distributions() -> Vec<(String, PathBuf)> {
    const LXSS: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss";
    let mut found = Vec::new();
    for id in subkeys() {
        let text = |name: &str| {
            let data = registry::value(&format!("{LXSS}\\{id}"), name).ok()??.data;
            let wide: Vec<u16> = data.as_chunks().0.iter().map(|two| u16::from_le_bytes(*two)).collect();
            Some(String::from_utf16_lossy(&wide).trim_end_matches('\0').to_owned())
        };
        let (Some(name), Some(folder)) = (text("DistributionName"), text("BasePath")) else { continue };
        let file = text("VhdFileName").filter(|file| !file.is_empty()).unwrap_or_else(|| "ext4.vhdx".to_owned());
        found.push((name, Path::new(folder.trim_start_matches(r"\\?\")).join(file)));
    }
    found
}

fn subkeys() -> Vec<String> {
    let mut key = HKEY::default();
    let path = w!(r"Software\Microsoft\Windows\CurrentVersion\Lxss");
    // SAFETY: the text ends with zero, `key` is valid memory for the result.
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path, None, KEY_READ, &mut key) }.is_err() {
        return Vec::new();
    }
    let mut names = Vec::new();
    loop {
        // No name of a key is longer than 255 characters.
        let (mut name, mut length) = ([0u16; 256], 256u32);
        let at = names.len() as u32;
        // SAFETY: `name` has room for `length` characters, the other results are not wanted.
        let next =
            unsafe { RegEnumKeyExW(key, at, Some(PWSTR(name.as_mut_ptr())), &mut length, None, None, None, None) };
        if next.is_err() {
            break;
        }
        names.push(String::from_utf16_lossy(&name[..length as usize]));
    }
    // SAFETY: the key was opened above and is closed only here.
    let _ = unsafe { RegCloseKey(key) };
    names
}

/// The disk with images and volumes. It belongs to no distribution, and can be moved in the settings.
fn docker(cx: &Context) -> Vec<(String, PathBuf)> {
    let settings = cx
        .var("APPDATA")
        .and_then(|folder| super::paths::read(&Path::new(&folder).join(r"Docker\settings-store.json")));
    let settings: serde_json::Value = settings.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    let moved = settings["CustomWslDistroDir"].as_str().filter(|folder| !folder.is_empty()).map(PathBuf::from);
    let usual = cx.var("LOCALAPPDATA").map(|folder| Path::new(&folder).join(r"Docker\wsl"));
    let hyper_v =
        cx.var("PROGRAMDATA").map(|folder| Path::new(&folder).join(r"DockerDesktop\vm-data\DockerDesktop.vhdx"));
    let places = moved.into_iter().chain(usual);
    let disks =
        places.flat_map(|p| [r"disk\docker_data.vhdx", r"data\ext4.vhdx", r"main\ext4.vhdx"].map(|disk| p.join(disk)));
    disks.chain(hyper_v).filter(|path| path.is_file()).map(|path| ("Docker".to_owned(), path)).collect()
}

/// What is inside of a virtual disk.
struct Disk {
    /// Bytes of the file that hold blocks with content, and its own tables
    full: u64,
    /// What the ext4 file system inside says is used
    used: Option<u64>,
}

/// As the file writes them: the first three parts of a GUID are little endian.
const TABLE_OF_BLOCKS: [u8; 16] =
    [0x66, 0x77, 0xC2, 0x2D, 0x23, 0xF6, 0x00, 0x42, 0x9D, 0x64, 0x11, 0x5E, 0x9B, 0xFD, 0x4A, 0x08];
const METADATA: [u8; 16] =
    [0x06, 0xA2, 0x7C, 0x8B, 0x90, 0x47, 0x9A, 0x4B, 0xB8, 0xFE, 0x57, 0x5F, 0x05, 0x0F, 0x88, 0x6E];
const FILE_PARAMETERS: [u8; 16] =
    [0x37, 0x67, 0xA1, 0xCA, 0x36, 0xFA, 0x43, 0x4D, 0xB3, 0xB6, 0x33, 0xF0, 0xAA, 0x44, 0xE7, 0x6B];
const DISK_SIZE: [u8; 16] =
    [0x24, 0x42, 0xA5, 0x2F, 0x1B, 0xCD, 0x76, 0x48, 0xB2, 0x11, 0x5D, 0xBE, 0xD8, 0x3B, 0xF4, 0xB8];
const SECTOR_SIZE: [u8; 16] =
    [0x1D, 0xBF, 0x41, 0x81, 0x6F, 0xA9, 0x09, 0x47, 0xBA, 0x47, 0xF2, 0x33, 0xA8, 0xFA, 0xAB, 0x5F];

fn at<const N: usize>(bytes: &[u8], from: usize) -> io::Result<[u8; N]> {
    let part = bytes.get(from..from + N).and_then(|part| part.try_into().ok());
    part.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
}

fn u32_at(bytes: &[u8], from: usize) -> io::Result<u32> {
    at(bytes, from).map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], from: usize) -> io::Result<u64> {
    at(bytes, from).map(u64::from_le_bytes)
}

impl Disk {
    fn read<R: Read + Seek>(file: &mut R) -> io::Result<Self> {
        let odd = || io::Error::from(io::ErrorKind::InvalidData);
        let mut part = |from: u64, length: usize| -> io::Result<Vec<u8>> {
            file.seek(SeekFrom::Start(from))?;
            let mut bytes = vec![0; length];
            file.read_exact(&mut bytes)?;
            Ok(bytes)
        };
        if part(0, 8)? != b"vhdxfile" {
            return Err(odd());
        }
        // Both tables list what is where: 32 bytes each, first the kind.
        let regions = part(192 * 1024, 64 * 1024)?;
        let region = |kind: [u8; 16]| -> io::Result<(u64, u32)> {
            let entries = regions[16..].as_chunks::<32>().0.iter().take(u32_at(&regions, 8)? as usize);
            let entry = entries.into_iter().find(|entry| entry[..16] == kind).ok_or_else(odd)?;
            Ok((u64_at(entry, 16)?, u32_at(entry, 24)?))
        };
        let ((blocks_at, blocks_length), (meta_at, _)) = (region(TABLE_OF_BLOCKS)?, region(METADATA)?);
        let meta = part(meta_at, 64 * 1024)?;
        let mut item = |kind: [u8; 16]| -> io::Result<Vec<u8>> {
            let entries = meta[32..].as_chunks::<32>().0.iter().take(usize::from(u16::from_le_bytes(at(&meta, 10)?)));
            let entry = entries.into_iter().find(|entry| entry[..16] == kind).ok_or_else(odd)?;
            part(meta_at + u64::from(u32_at(entry, 16)?), 8)
        };
        let block = u64::from(u32_at(&item(FILE_PARAMETERS)?, 0)?);
        let (size, sector) = (u64_at(&item(DISK_SIZE)?, 0)?, u64::from(u32_at(&item(SECTOR_SIZE)?, 0)?));
        if !(MB..=256 * MB).contains(&block) || !matches!(sector, 512 | 4096) || size > 64 << 40 {
            return Err(odd());
        }
        // After so many blocks stands one entry of another kind in the table.
        let group = (sector << 23) / block;
        let count = size.div_ceil(block);
        let length = (count + count.saturating_sub(1) / group) * 8;
        if length > u64::from(blocks_length) {
            return Err(odd());
        }
        let table = part(blocks_at, length as usize)?;
        let entry = |n: u64| u64_at(&table, ((n + n / group) * 8) as usize);
        // Fully or partly there. All other states take no space once the file was made smaller.
        let is_there = |entry: u64| matches!(entry & 7, 6 | 7);
        let mut full = u64::from(blocks_length) + 4 * MB;
        for n in 0..count {
            if is_there(entry(n)?) {
                full += block;
            }
        }
        let first = entry(0)?;
        let used =
            if is_there(first) { part((first >> 20) * MB + 1024, 1024).ok().and_then(|s| ext4(&s)) } else { None };
        Ok(Self { full, used })
    }
}

/// What is used according to the main block of an ext4 file system, without its own tables. See
/// https://docs.kernel.org/filesystems/ext4/super.html
fn ext4(block: &[u8]) -> Option<u64> {
    if u16::from_le_bytes(at(block, 0x38).ok()?) != 0xEF53 {
        return None;
    }
    let wide = u32_at(block, 0x60).ok()? & 0x80 != 0;
    let number = |low: usize, high: usize| {
        let high = if wide { u64::from(u32_at(block, high).ok()?) << 32 } else { 0 };
        Some(u64::from(u32_at(block, low).ok()?) | high)
    };
    let (all, free) = (number(0x4, 0x150)?, number(0xC, 0x158)?);
    let own = u64::from(u32_at(block, 0x248).ok()?);
    let size = 1024u64.checked_shl(u32_at(block, 0x18).ok()?)?;
    all.checked_sub(free)?.checked_sub(own)?.checked_mul(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disk of 100 blocks with 1 MB: 0 and 1 are full, 2 was given back but still takes space, 3 is empty.
    fn sample() -> Vec<u8> {
        let mut disk = vec![0; 8 * MB as usize];
        let mut put = |at: usize, bytes: &[u8]| disk[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"vhdxfile");
        let regions = 192 * 1024;
        put(regions, b"regi");
        put(regions + 8, &2u32.to_le_bytes());
        for (n, (kind, place)) in [(TABLE_OF_BLOCKS, 3 * MB), (METADATA, 2 * MB)].into_iter().enumerate() {
            put(regions + 16 + 32 * n, &kind);
            put(regions + 32 + 32 * n, &place.to_le_bytes());
            put(regions + 40 + 32 * n, &(MB as u32).to_le_bytes());
        }
        let meta = 2 * MB as usize;
        put(meta, b"metadata");
        put(meta + 10, &3u16.to_le_bytes());
        for (n, (kind, value)) in
            [(FILE_PARAMETERS, MB), (DISK_SIZE, 100 * MB), (SECTOR_SIZE, 512)].into_iter().enumerate()
        {
            let place = 64 * 1024 + 8 * n;
            put(meta + 32 + 32 * n, &kind);
            put(meta + 48 + 32 * n, &(place as u32).to_le_bytes());
            put(meta + place, &value.to_le_bytes());
        }
        for (n, entry) in [(5 << 20) | 6, (6 << 20) | 6, (7 << 20) | 3u64].into_iter().enumerate() {
            put(3 * MB as usize + 8 * n, &entry.to_le_bytes());
        }
        // Inside: 1000 blocks of 4 KB, 700 free, 100 for its own tables
        let ext4 = 5 * MB as usize + 1024;
        for (at, value) in [(0x4, 1000u32), (0xC, 700), (0x18, 2), (0x38, 0xEF53), (0x248, 100)] {
            put(ext4 + at, &value.to_le_bytes());
        }
        disk
    }

    #[test]
    fn full_and_empty_blocks_are_told_apart() {
        let disk = Disk::read(&mut io::Cursor::new(sample())).unwrap();
        assert_eq!(disk.full, 2 * MB + 5 * MB, "two blocks and the tables");
        assert_eq!(disk.used, Some(200 * 4096));
    }

    #[test]
    fn a_broken_file_is_refused() {
        let mut broken = sample();
        broken[2 * MB as usize + 64 * 1024 + 8 + 5] = 0xff;
        assert!(Disk::read(&mut io::Cursor::new(broken)).is_err(), "a disk larger than its table");
        assert!(Disk::read(&mut io::Cursor::new(b"vhdxfile")).is_err());
        assert!(Disk::read(&mut io::Cursor::new(vec![0; 1024])).is_err());
    }
}
