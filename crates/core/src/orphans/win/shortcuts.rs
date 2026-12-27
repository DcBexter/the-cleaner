//! Shortcuts in the start menu, on the desktop and in the quick launch bar whose target is missing.

use super::key::Key;
use super::{Computer, FOLDERS, Hit, share};
use crate::context::is_elevated;
use crate::finding::Change;
use crate::journal::{Journal, MOVED, new_run};
use crate::orphans::command::{Presence, Probe, expand, missing_path};
use crate::sweep;
use crate::sweep::tasks::Com;
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, IPersistFile, IPersistStream, STGM_READ,
};
use windows::Win32::UI::Shell::{
    IShellLinkDataList, IShellLinkW, SHCreateMemStream, SLDF_HAS_DARWINID, SLGP_RAWPATH, SLR_NO_UI, SLR_NOSEARCH,
    SLR_NOUPDATE, ShellLink,
};
use windows::core::{HSTRING, Interface, Result};

const FOLDERS_OF_ALL: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";

/// Key and value that name the folder, what is below it, and how many levels of subfolders. On the desktop people keep
/// whole projects, so there only the first level counts.
const PLACES: &[(&str, &str, &str, u8)] = &[
    (FOLDERS, "Start Menu", "", 8),
    (FOLDERS, "Desktop", "", 1),
    (FOLDERS, "AppData", r"\Microsoft\Internet Explorer\Quick Launch", 8),
    (FOLDERS_OF_ALL, "Common Start Menu", "", 8),
    (FOLDERS_OF_ALL, "Common Desktop", "", 1),
];

/// How long Windows may look for a target that was moved, in milliseconds.
const PATIENCE: u32 = 500;

/// A shortcut in a folder of `PLACES`.
struct Link {
    file: PathBuf,
    /// Where it goes instead of being deleted
    to: PathBuf,
}

pub(super) fn find(computer: &Computer) -> Vec<Hit> {
    let probe = computer.probe(false);
    let (run, mut links) = (new_run(), Vec::new());
    for &(key, value, below, depth) in PLACES {
        let place = Key::open(key).and_then(|key| key.text(value)).and_then(|text| expand(&text, &probe)?.pop());
        let Some(top) = place.map(|folder| PathBuf::from(folder + below)).filter(|top| is_near(top, &probe)) else {
            continue;
        };
        let mut files = Vec::new();
        collect(&top, depth, &mut files);
        let Some(kept) = kept_in(computer, &top, run) else { continue };
        // With a folder of its own for each, so two with the same name do not get in each other's way.
        let next = links.len();
        links.extend(files.into_iter().enumerate().filter_map(|(nr, file)| {
            let to = kept.join((next + nr).to_string()).join(file.file_name()?);
            Some(Link { file, to })
        }));
    }
    // Reading one takes a moment, so several threads share them.
    share(links, 8, |links| {
        let _com = Com::of(COINIT_APARTMENTTHREADED);
        links.into_iter().filter_map(|link| check(link, computer)).collect()
    })
}

/// The folder where shortcuts wait until they are brought back or their backup goes, as a rule with our history. Moving
/// only works on the same drive, so for a desktop somewhere else it is a folder beside that.
fn kept_in(computer: &Computer, top: &Path, run: u64) -> Option<PathBuf> {
    let ours = if is_elevated() { Journal::admin_dir() } else { Journal::default_dir(computer.cx) };
    let drive = |path: &Path| path.components().next().map(|drive| drive.as_os_str().to_ascii_uppercase());
    let beside = ours.filter(|ours| drive(ours) == drive(top)).or_else(|| Some(top.parent()?.to_owned()))?;
    Some(beside.join(MOVED).join(run.to_string()))
}

/// On a drive of this computer. A desktop on a server is not read.
fn is_near(folder: &Path, probe: &dyn Probe) -> bool {
    let text = folder.to_string_lossy();
    text.get(1..2) == Some(":")
        && text.chars().next().is_some_and(|drive| probe.fixed_drive(drive.to_ascii_uppercase()))
}

/// All shortcuts in the folder. Links to other folders are not followed.
fn collect(folder: &Path, depth: u8, files: &mut Vec<PathBuf>) {
    /// Files that a cloud keeps, reading one would load it: OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS
    const ELSEWHERE: u32 = 0x1000 | 0x4_0000 | 0x40_0000;
    /// A shortcut has a few thousand bytes.
    const LARGE: u64 = 1 << 20;
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && depth > 0 {
            collect(&entry.path(), depth - 1, files);
        } else if kind.is_file()
            && entry.path().extension().is_some_and(|ending| ending.eq_ignore_ascii_case("lnk"))
            && entry.metadata().is_ok_and(|meta| meta.file_attributes() & ELSEWHERE == 0 && meta.len() < LARGE)
        {
            files.push(entry.path());
        }
    }
}

/// The shortcut when its target is missing. One that cannot be read stays.
fn check(link: Link, computer: &Computer) -> Option<Hit> {
    let admin = sweep::needs_admin(&link.file);
    let probe = &computer.probe(admin);
    let missing = missing_path(&target(&link.file).ok()??, probe)?;
    // On a busy computer Windows sometimes does not answer in time, and then nobody knows.
    if moved_to(&link.file).ok()?.is_some_and(|place| probe.look(&place) != Presence::Missing) {
        return None;
    }
    let folder = link.file.parent()?.file_name()?.to_string_lossy();
    let name = format!("{} ({folder})", link.file.file_name()?.to_string_lossy());
    Some(Hit::new(&name, missing, Change::MoveFile { from: link.file, to: link.to }, admin))
}

/// Every path in the shortcuts of these folders, with so many levels below, for `dev`: the target, and all texts, because a
/// program may also stand among the arguments of another one.
pub fn commands(folders: &[(PathBuf, u8)]) -> Vec<String> {
    let mut files = Vec::new();
    folders.iter().for_each(|(folder, depth)| collect(folder, *depth, &mut files));
    // Where a text in UTF-16 begins, nobody knows without reading the whole format. So both ways to pair the bytes.
    let texts = |file: &PathBuf| {
        let bytes = fs::read(file).unwrap_or_default();
        let read = |bytes: &[u8]| {
            let units: Vec<u16> = bytes.as_chunks().0.iter().map(|two| u16::from_le_bytes(*two)).collect();
            String::from_utf16_lossy(&units).replace(char::is_control, "\n")
        };
        [read(&bytes), read(bytes.get(1..).unwrap_or_default())]
    };
    share(files, 8, |files| {
        let _com = Com::of(COINIT_APARTMENTTHREADED);
        files.iter().flat_map(|file| target(file).ok().flatten().into_iter().chain(texts(file))).collect()
    })
}

/// The path in a shortcut as it is written there. Windows does not go looking for it, neither on the disk nor in the
/// network. `None` when it does not lead to a path, or when Windows Installer looks after it.
fn target(file: &Path) -> Result<Option<String>> {
    // Read here and not by the shell, which takes several times as long.
    // SAFETY: copies the bytes.
    let bytes = unsafe { SHCreateMemStream(Some(&fs::read(file)?)) };
    // SAFETY: COM runs on this thread, and nobody keeps the stream.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistStream>()?.Load(bytes.as_ref())?;
        if link.cast::<IShellLinkDataList>()?.GetFlags()? & SLDF_HAS_DARWINID.0 as u32 != 0 {
            return Ok(None);
        }
        path_of(&link)
    }
}

/// Where the target is now, when somebody renamed or moved it: Windows finds it at a double click, so the shortcut still
/// works. Only asked for the few that lead nowhere on a drive of this computer. It does not search the disk, asks
/// nothing and changes nothing. `Ok(None)` when Windows does not find it either, an error when it ran out of time.
fn moved_to(file: &Path) -> std::result::Result<Option<String>, TimedOut> {
    let started = Instant::now();
    let place = resolved(file);
    let in_time = started.elapsed() < Duration::from_millis(PATIENCE.into());
    if place.is_some() || in_time { Ok(place) } else { Err(TimedOut) }
}

#[derive(Debug)]
struct TimedOut;

fn resolved(file: &Path) -> Option<String> {
    let flags = (SLR_NO_UI.0 | SLR_NOUPDATE.0 | SLR_NOSEARCH.0) as u32 | PATIENCE << 16;
    // SAFETY: COM runs on this thread. There is no window, and the name lives during the call.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        // By its name and not from memory: the target may have moved together with the shortcut.
        link.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(file), STGM_READ).ok()?;
        link.Resolve(HWND::default(), flags).ok()?;
        path_of(&link).ok()?
    }
}

fn path_of(link: &IShellLinkW) -> Result<Option<String>> {
    let mut path = [0u16; 1024];
    // SAFETY: the buffer is passed with its length.
    unsafe { link.GetPath(&mut path, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)? };
    let end = path.iter().position(|c| *c == 0).unwrap_or(0);
    // Broken letters would make another path.
    Ok(String::from_utf16(&path[..end]).ok().filter(|path| !path.is_empty()))
}

/// Makes a real shortcut.
#[cfg(test)]
pub fn plant(file: &str, target: &str) {
    plant_with(file, target, "");
}

#[cfg(test)]
pub fn plant_with(file: &str, target: &str, args: &str) {
    let _com = Com::of(COINIT_APARTMENTTHREADED);
    // SAFETY: COM runs on this thread, all texts live during the calls.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        link.SetPath(&HSTRING::from(target)).unwrap();
        link.SetArguments(&HSTRING::from(args)).unwrap();
        link.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(file), false).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;
    use crate::journal::{rename_fixture, write_fixture};
    use crate::sweep;

    /// Temp folders may be written with a short name, and those are not clear.
    fn real(dir: &tempfile::TempDir) -> String {
        fs::canonicalize(dir.path()).unwrap().to_str().unwrap().trim_start_matches(r"\\?\").to_owned()
    }

    fn found(root: &str) -> Vec<Hit> {
        let mut files = Vec::new();
        collect(Path::new(root), 0, &mut files);
        files.sort();
        let cx = Context::new();
        let computer = Computer::of(&cx);
        let _com = Com::of(COINIT_APARTMENTTHREADED);
        let link = |file: PathBuf| Link { to: file.with_extension("moved"), file };
        files.into_iter().filter_map(|file| check(link(file), &computer)).collect()
    }

    /// Makes real shortcuts in a folder of its own and reads them again.
    #[test]
    fn a_shortcut_counts_by_the_path_written_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(&dir);
        let make = |name: &str, target: &str| plant(&format!(r"{root}\{name}"), target);
        make("Gone.lnk", &format!(r"{root}\old\app.exe"));
        make("Here.lnk", &root);
        make("Server.lnk", r"\\surely-not-a-server\share\app.exe");
        let hits = found(&root);
        assert_eq!(hits.len(), 1, "{hits:?}");
        let folder = Path::new(&root).file_name().unwrap().to_str().unwrap();
        assert!(hits[0].label.eq_ignore_ascii_case(&format!(r"Gone.lnk ({folder}) -> {root}\old\app.exe")));
    }

    /// Windows remembers the file itself and not only its name.
    #[test]
    fn a_target_in_a_renamed_folder_is_not_gone() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(&dir);
        let (old, new) = (format!(r"{root}\Bills"), format!(r"{root}\Bills 2026"));
        fs::create_dir(&old).unwrap();
        write_fixture(&Path::new(&old).join("report.txt"), "x");
        plant(&format!(r"{root}\Report.lnk"), &format!(r"{old}\report.txt"));
        assert!(found(&root).is_empty(), "nothing has happened yet");
        rename_fixture(Path::new(&old), Path::new(&new));
        let _com = Com::of(COINIT_APARTMENTTHREADED);
        let link = format!(r"{root}\Report.lnk");
        let place = (0..20).find_map(|_| moved_to(Path::new(&link)).ok()).expect("an answer in time");
        assert_eq!(place.map(|place| place.to_lowercase()), Some(format!(r"{new}\report.txt").to_lowercase()));
        assert!(found(&root).is_empty(), "a double click still opens it");
    }

    /// A setup may make the shortcut anew between search and cleaning, or bring back the program.
    #[test]
    fn a_shortcut_that_is_new_or_works_again_stays() {
        // In the profile: elsewhere it takes administrator rights to clean up. And with those only where nobody else
        // can write.
        let home = std::env::home_dir().unwrap();
        let temp = if is_elevated() { home } else { home.join(r"AppData\Local\Temp") };
        let dir = tempfile::tempdir_in(temp).unwrap();
        let root = real(&dir);
        let (link, program) = (format!(r"{root}\App.lnk"), format!(r"{root}\app.exe"));
        plant(&link, &program);
        let mut hits = found(&root);
        let change = hits.remove(0).checked().expect("a hit").change;
        assert_eq!(sweep::possible(&change), Ok(()));
        write_fixture(Path::new(&program), "x");
        assert!(sweep::possible(&change).is_err_and(|why| why.en.contains("there again")));
        rename_fixture(Path::new(&program), Path::new(&format!(r"{root}\other.exe")));
        assert_eq!(sweep::possible(&change), Ok(()));
        plant(&link, &format!(r"{root}\new\app.exe"));
        assert!(sweep::possible(&change).is_err_and(|why| why.en.contains("has changed since")));
    }
}
