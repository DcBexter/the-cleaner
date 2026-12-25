//! Shortcuts in the start menu, on the desktop and in the quick launch bar whose target is missing.

use super::{Com, Computer, owned, share};
use crate::finding::{Area, FileSet, Finding, Part, Risk, Way};
use crate::orphans::command::{Probe, missing_path};
use crate::text::t;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::thread;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoTaskMemFree, IPersistStream,
};
use windows::Win32::UI::Shell::{
    FOLDERID_CommonStartMenu, FOLDERID_Desktop, FOLDERID_PublicDesktop, FOLDERID_QuickLaunch, FOLDERID_StartMenu,
    IShellLinkDataList, IShellLinkW, KF_FLAG_DONT_VERIFY, SHCreateMemStream, SHGetKnownFolderPath, SLDF_HAS_DARWINID,
    SLGP_RAWPATH, ShellLink,
};
use windows::core::{GUID, Interface, Result};

/// Folder, how many levels of subfolders, and whether it belongs to all users. On the desktop people keep whole
/// projects, so there only the first level counts.
const FOLDERS: &[(GUID, u8, bool)] = &[
    (FOLDERID_StartMenu, 8, false),
    (FOLDERID_Desktop, 1, false),
    (FOLDERID_QuickLaunch, 8, false),
    (FOLDERID_CommonStartMenu, 8, true),
    (FOLDERID_PublicDesktop, 1, true),
];
const TITLE: (&str, &str) = ("Verknüpfungen ohne Ziel", "Shortcuts without a target");

pub fn find(computer: &Computer, found: &(dyn Fn(Finding) + Sync)) {
    thread::scope(|scope| {
        for admin in [false, true] {
            scope.spawn(move || {
                let mut files = Vec::new();
                for (id, depth, _) in FOLDERS.iter().filter(|folder| folder.2 == admin) {
                    if let Some(folder) = known_folder(id).filter(|folder| is_near(folder, computer)) {
                        collect(&folder, *depth, &mut files);
                    }
                }
                found_in(dead(&files, computer, admin), admin).into_iter().for_each(found);
            });
        }
    });
}

struct Dead {
    folder: PathBuf,
    name: String,
    target: String,
}

fn found_in(dead: Vec<Dead>, admin: bool) -> Option<Finding> {
    let mut names: BTreeMap<&Path, Vec<String>> = BTreeMap::new();
    for one in &dead {
        names.entry(&one.folder).or_default().push(one.name.clone());
    }
    let sets = names
        .into_iter()
        .map(|(folder, only)| FileSet { only, deep: false, ..FileSet::all(folder.to_path_buf(), Way::Bin) })
        .collect();
    let (id, title) = owned("orphan:shortcuts", TITLE, admin);
    let mut finding = Finding::of_files(
        &id,
        Area::Orphans,
        Risk::Touchy,
        title,
        t(
            "Verknüpfungen im Startmenü, auf dem Desktop oder in der Schnellstartleiste, deren Ziel nicht mehr da ist.",
            "Shortcuts in the start menu, on the desktop or in the quick launch bar whose target is gone.",
        ),
        t("Sie liegen dann im Papierkorb.", "They are in the recycle bin then."),
        sets,
    )?;
    // Where a shortcut leads says more than the folder it lies in.
    let kept: Vec<_> = finding.plan_files().into_iter().flatten().map(|set| set.folder.clone()).collect();
    let parts = dead.iter().filter(|one| kept.contains(&one.folder)).map(|one| {
        let bytes = fs::symlink_metadata(one.folder.join(&one.name)).map_or(0, |meta| meta.len());
        Part { name: format!("{} -> {}", one.name, one.target), bytes }
    });
    let (bytes, count, parts) = (finding.bytes, finding.count, parts.collect());
    finding = finding.measured(bytes, count, parts);
    Some(finding)
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: `id` lives during the call. Windows allocates the text, and it is freed below in every case.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let path = OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(path.into())
    }
}

/// On a drive of this computer. A desktop on a server is not read.
fn is_near(folder: &Path, computer: &Computer) -> bool {
    let text = folder.to_string_lossy();
    text.get(1..2) == Some(":")
        && text.chars().next().is_some_and(|drive| computer.probe(false).fixed_drive(drive.to_ascii_uppercase()))
}

/// All shortcuts in the folder. Links to other folders are not followed.
fn collect(folder: &Path, depth: u8, files: &mut Vec<(PathBuf, String)>) {
    /// Files that a cloud keeps, reading one would load it: OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS
    const ELSEWHERE: u32 = 0x1000 | 0x4_0000 | 0x40_0000;
    /// A shortcut has a few thousand bytes.
    const LARGE: u64 = 1 << 20;
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && depth > 0 {
            collect(&entry.path(), depth - 1, files);
        } else if let Some(name) = entry.file_name().to_str().filter(|name| name.to_lowercase().ends_with(".lnk"))
            && kind.is_file()
            && entry.metadata().is_ok_and(|meta| meta.file_attributes() & ELSEWHERE == 0 && meta.len() < LARGE)
        {
            files.push((folder.to_path_buf(), name.to_owned()));
        }
    }
}

/// The shortcuts whose target is missing. Reading one takes a moment, so several threads share them.
fn dead(files: &[(PathBuf, String)], computer: &Computer, admin: bool) -> Vec<Dead> {
    let probe = &computer.probe(admin);
    share(files, 8, |files| {
        // The shell wants a thread of its own kind.
        let _com = Com::start(COINIT_APARTMENTTHREADED);
        let mut dead = Vec::new();
        for (folder, name) in files {
            // One that cannot be read stays.
            let Ok(Some(target)) = target(&folder.join(name)) else { continue };
            if let Some(target) = missing_path(&target, probe) {
                dead.push(Dead { folder: folder.clone(), name: name.clone(), target });
            }
        }
        dead
    })
}

/// The path in a shortcut as it is written there. Windows does not go looking for it (`Resolve`), neither on the disk
/// nor in the network. `None` when it does not lead to a path, or when Windows Installer looks after it.
fn target(file: &Path) -> Result<Option<String>> {
    // Read here and not by the shell, which takes several times as long.
    // SAFETY: copies the bytes.
    let bytes = unsafe { SHCreateMemStream(Some(&fs::read(file)?)) };
    let mut path = [0u16; 1024];
    // SAFETY: COM runs on this thread. The buffer is passed with its length, and nobody keeps it.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistStream>()?.Load(bytes.as_ref())?;
        if link.cast::<IShellLinkDataList>()?.GetFlags()? & SLDF_HAS_DARWINID.0 as u32 != 0 {
            return Ok(None);
        }
        link.GetPath(&mut path, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
    }
    let end = path.iter().position(|c| *c == 0).unwrap_or(0);
    Ok((end > 0).then(|| String::from_utf16_lossy(&path[..end])))
}

/// Makes a real shortcut.
#[cfg(test)]
pub fn plant(file: &str, target: &str) {
    use windows::Win32::System::Com::IPersistFile;
    use windows::core::HSTRING;
    let _com = Com::start(COINIT_APARTMENTTHREADED);
    // SAFETY: COM runs on this thread, all texts live during the calls.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        link.SetPath(&HSTRING::from(target)).unwrap();
        link.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(file), false).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;

    /// Makes real shortcuts in a folder of its own and reads them again.
    #[test]
    fn a_shortcut_counts_by_the_path_written_in_it() {
        let dir = tempfile::tempdir().unwrap();
        // Temp folders may be written with a short name, and those are not clear.
        let root = fs::canonicalize(dir.path()).unwrap();
        let root = root.to_str().unwrap().trim_start_matches(r"\\?\").to_owned();
        let make = |name: &str, target: &str| plant(&format!(r"{root}\{name}"), target);
        make("Gone.lnk", &format!(r"{root}\old\app.exe"));
        make("Here.lnk", &root);
        make("Server.lnk", r"\\surely-not-a-server\share\app.exe");
        let mut files = Vec::new();
        collect(Path::new(&root), 0, &mut files);
        assert_eq!(files.len(), 3);
        let cx = Context::new();
        let dead = dead(&files, &Computer::of(&cx), false);
        let names: Vec<_> = dead.iter().map(|dead| dead.name.as_str()).collect();
        assert_eq!(names, ["Gone.lnk"]);
        assert!(dead[0].target.eq_ignore_ascii_case(&format!(r"{root}\old\app.exe")));
    }
}
