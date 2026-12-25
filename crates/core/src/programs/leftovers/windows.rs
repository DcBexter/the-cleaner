//! The folders and registry keys of programs that are gone from Windows, and the programs that went earlier.
//!
//! Two reaches: what belongs to this user, and what belongs to the computer. For the second one only what Windows
//! itself wrote down counts as proof. Every program can write to the profile and its registry, so nothing from there
//! may decide what goes with administrator rights.

use super::super::key::Key;
use super::super::windows::expand;
use super::{Gone, SHARED, There, bare, holds_program, in_place, is_used, makers_of, names_of, of_folders};
use crate::context::{self, Context};
use crate::finding::{Area, Change, Finding, Part, Plan, Risk};
use crate::places;
use crate::programs::Program;
use crate::sweep::registry;
use crate::text::t;
use ::windows::Win32::Storage::FileSystem::GetDriveTypeW;
use ::windows::core::HSTRING;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    User,
    Machine,
}

/// Folders and keys in which every program has its own, and the ones programs are installed in.
struct Places {
    data: Vec<PathBuf>,
    programs: Vec<PathBuf>,
    /// The keys with what is in them
    keys: Vec<(&'static str, Vec<String>)>,
}

impl Places {
    fn of(cx: &Context, reach: Reach) -> Self {
        let folders = |list: &[(&str, &str)]| -> Vec<PathBuf> {
            list.iter().filter_map(|(name, rest)| Some(Path::new(&cx.var(name)?).join(rest))).collect()
        };
        let (data, programs, keys) = match reach {
            Reach::User => (
                &[("APPDATA", ""), ("LOCALAPPDATA", ""), ("USERPROFILE", r"AppData\LocalLow")][..],
                &[("LOCALAPPDATA", "Programs")][..],
                &[r"HKCU\Software"][..],
            ),
            Reach::Machine => (
                &[("ProgramData", "")][..],
                &[("ProgramFiles", ""), ("ProgramFiles(x86)", "")][..],
                &[r"HKLM\Software", r"HKLM\Software\WOW6432Node"][..],
            ),
        };
        let keys = keys.iter().map(|root| (*root, keys_in(root))).collect();
        Self { data: folders(data), programs: folders(programs), keys }
    }
}

fn keys_in(key: &str) -> Vec<String> {
    Key::open(key).map(|key| key.names()).unwrap_or_default()
}

/// One search, with everything that is asked more than once.
struct Search<'a> {
    cx: &'a Context,
    others: &'a [Program],
    there: There,
    user: Places,
    machine: Places,
    /// Found already. Several names may lead to the same folder.
    taken: RefCell<HashSet<String>>,
}

impl<'a> Search<'a> {
    fn new(cx: &'a Context, others: &'a [Program]) -> Self {
        let places = |reach| Places::of(cx, reach);
        let (user, machine) = (places(Reach::User), places(Reach::Machine));
        Self { cx, others, there: There::of(others), user, machine, taken: RefCell::default() }
    }

    fn places(&self, reach: Reach) -> &Places {
        if reach == Reach::User { &self.user } else { &self.machine }
    }

    fn is_new(&self, what: &str) -> bool {
        self.taken.borrow_mut().insert(what.to_lowercase())
    }

    /// The findings for one program. `proven` is the folder it was installed in.
    fn run(&self, area: Area, title: &str, maker: Option<&str>, proven: Option<&Path>, reach: Reach) -> Vec<Finding> {
        let gone = Gone::of(title, maker, &self.there);
        let id = format!("{}#{}", id_of(title, maker), if reach == Reach::User { "user" } else { "computer" });
        let places = self.places(reach);
        let all = places.data.iter().chain(&places.programs);
        let mut folders: Vec<PathBuf> = all.flat_map(|place| in_place(self.cx, place, &gone)).collect();
        folders.retain(|folder| !holds_program(folder));
        // Some name "D:\Games" as their folder. With programs in it, it has to carry the name of this one.
        let name = |folder: &Path| bare(&folder.file_name().unwrap_or_default().to_string_lossy());
        let is_own = |folder: &&Path| names_of(title).contains(&name(folder)) || !holds_program(folder);
        let is_new = |proven: &&Path| !folders.iter().any(|other| proven.starts_with(other));
        if let Some(proven) = proven.filter(is_own).filter(is_new) {
            folders.retain(|other| !other.starts_with(proven));
            folders.push(proven.to_path_buf());
        }
        folders.retain(|folder| !is_used(folder, self.others) && self.is_new(&folder.to_string_lossy()));
        let mut found = of_folders(&format!("{id}-folders"), area, title, folders);
        found.extend(self.keys(&format!("{id}-keys"), area, title, &gone, reach));
        found
    }

    fn keys(&self, id: &str, area: Area, title: &str, gone: &Gone, reach: Reach) -> Option<Finding> {
        let mut keys = Vec::new();
        for (root, names) in &self.places(reach).keys {
            let below = |key: Option<&str>| match key {
                None => names.clone(),
                Some(name) => keys_in(&format!(r"{root}\{name}")),
            };
            keys.extend(gone.find(&below).iter().map(|hit| format!(r"{root}\{}", hit.join(r"\"))));
        }
        let change = |key: &String| Change::RegKey { key: key.clone() };
        keys.retain(|key| registry::allowed(&change(key)).is_ok() && self.is_new(key));
        if keys.is_empty() {
            return None;
        }
        let mut finding = Finding::new(
            id,
            area,
            Risk::Touchy,
            t(&format!("Registry-Reste von {title}"), &format!("Registry leftovers of {title}")),
            t("Schlüssel, die nur dieses Programm benutzt hat.", "Keys only this program used."),
            t(
                "Seine Einstellungen sind weg. Im Verlauf lassen sie sich zurückholen.",
                "Its settings are gone. They can be brought back in the history.",
            ),
            Plan::Changes(keys.iter().map(change).collect()),
        );
        finding.admin = reach == Reach::Machine;
        let count = keys.len() as u64;
        Some(finding.measured(0, count, keys.into_iter().map(|name| Part { name, bytes: 0 }).collect()))
    }
}

/// The same for "Tool 2.0 (x64)" by "Kestrel GmbH" in the list of programs and "tool" by "kestrel gmbh" in the notes of
/// Windows, so the helper finds it again.
fn id_of(title: &str, maker: Option<&str>) -> String {
    let last = |names: Vec<String>| names.into_iter().last().unwrap_or_default();
    format!("leftover:{}|{}", last(names_of(title)), last(makers_of(maker)))
}

/// What `program` left behind, right after it was removed.
pub(in crate::programs) fn of(cx: &Context, program: &Program, others: &[Program]) -> Vec<Finding> {
    let search = Search::new(cx, others);
    let (title, maker) = (program.title.as_str(), program.publisher.as_deref());
    // Windows clears away the folder of a Store app itself.
    let folder = program.folder.as_deref().filter(|_| program.kind != super::super::Kind::Store);
    let (admin, own) = match folder {
        Some(folder) if places::needs_admin(folder) => (Some(folder), None),
        folder => (None, folder),
    };
    let mut found = search.run(Area::Programs, title, maker, own, Reach::User);
    if context::is_elevated() {
        found.extend(search.run(Area::Programs, title, maker, admin, Reach::Machine));
    } else {
        // The helper with administrator rights searches again and has nothing but the notes of Windows. So nothing is
        // offered here that it would not find.
        let names = names_of(title);
        for gone in earlier(&search).into_iter().filter(|gone| gone.reach == Reach::Machine) {
            if names_of(&gone.title).iter().any(|name| names.contains(name))
                || (admin.is_some() && gone.folder.as_deref() == admin)
            {
                found.extend(search.run(Area::Programs, &gone.title, gone.maker(), gone.folder.as_deref(), gone.reach));
            }
        }
    }
    found
}

/// Programs that were removed earlier: started once, and now their file is gone.
pub(in crate::programs) fn old(cx: &Context, others: &[Program], found: &(dyn Fn(Finding) + Sync)) {
    let search = Search::new(cx, others);
    for gone in earlier(&search) {
        let findings = search.run(Area::Orphans, &gone.title, gone.maker(), gone.folder.as_deref(), gone.reach);
        findings.into_iter().for_each(found);
    }
}

/// A program file that was started once, with what it said about itself.
#[derive(Clone, Default)]
struct Started {
    title: String,
    maker: String,
}

/// By path
type Notes = BTreeMap<String, Started>;

/// What the profile remembers: the names Explorer has shown.
fn notes_of_user() -> Notes {
    const SHOWN: &str = r"HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache";
    let mut notes = Notes::new();
    for (name, text) in Key::open(SHOWN).map(|key| key.texts()).unwrap_or_default() {
        if let Some(file) = name.strip_suffix(".FriendlyAppName") {
            notes.entry(file.to_owned()).or_default().title = text;
        } else if let Some(file) = name.strip_suffix(".ApplicationCompany") {
            notes.entry(file.to_owned()).or_default().maker = text;
        }
    }
    notes
}

/// What Windows 11 writes down about started programs. Only the system can write there, everybody can read it.
fn notes_of_windows(cx: &Context) -> Notes {
    let folder = Path::new(&cx.var("SystemRoot").unwrap_or_default()).join(r"appcompat\pca");
    let read = |name: &str| fs::read(folder.join(name)).unwrap_or_default();
    let mut notes = Notes::new();
    parse_launched(&String::from_utf8_lossy(&read("PcaAppLaunchDic.txt")), &mut notes);
    for name in ["PcaGeneralDb0.txt", "PcaGeneralDb1.txt"] {
        let units: Vec<u16> = read(name).as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        parse_general(&String::from_utf16_lossy(&units), &|path| expand(cx, path), &mut notes);
    }
    notes
}

/// `C:\path\tool.exe|time` per line. A path that was not read properly would look like a missing file.
fn parse_launched(text: &str, notes: &mut Notes) {
    let files = text.lines().filter_map(|line| line.split_once('|')).map(|(file, _)| file);
    for file in files.filter(|file| !file.contains('\u{FFFD}')) {
        notes.entry(file.to_owned()).or_default();
    }
}

/// `time|kind|%programfiles%\path\tool.exe|title|maker|version|…` per line
fn parse_general(text: &str, expand: &dyn Fn(&str) -> String, notes: &mut Notes) {
    for line in text.lines() {
        let fields: Vec<&str> = line.split('|').collect();
        if let [_, _, file, title, maker, _, ..] = fields[..]
            && !line.contains('\u{FFFD}')
        {
            let started = Started { title: title.trim().to_owned(), maker: maker.trim().to_owned() };
            notes.insert(expand(file), started);
        }
    }
}

/// A program that was removed earlier.
#[derive(Clone, PartialEq, Eq)]
struct Earlier {
    title: String,
    maker: String,
    /// It was installed there, and the folder still exists without a program in it.
    folder: Option<PathBuf>,
    reach: Reach,
}

impl Earlier {
    fn maker(&self) -> Option<&str> {
        (!self.maker.is_empty()).then_some(&self.maker)
    }
}

fn earlier(search: &Search) -> Vec<Earlier> {
    let split = |notes: Notes| -> (Notes, Notes) { notes.into_iter().partition(|(file, _)| is_gone(Path::new(file))) };
    let ((mut user, user_there), (mut windows, windows_there)) =
        (split(notes_of_user()), split(notes_of_windows(search.cx)));
    // Also what is only started and has no entry, such as a portable one: its name proves nothing about another copy.
    let mut there: HashSet<String> = search.there.names.iter().cloned().collect();
    there.extend(user_there.values().chain(windows_there.values()).flat_map(|started| names_of(&started.title)));
    // The same file somewhere else: the program was updated or has moved.
    let name = |file: &String| file.rsplit('\\').next().unwrap_or_default().to_lowercase();
    let files: HashSet<String> = user_there.keys().chain(windows_there.keys()).map(name).collect();
    for notes in [&mut user, &mut windows] {
        notes.retain(|file, _| !files.contains(&name(file)));
    }
    let machine = &search.machine.programs;
    let own = &search.user.programs;
    let mut all = group(&windows, machine, Reach::Machine);
    all.extend(group(&user, own, Reach::User).into_iter().chain(group(&windows, own, Reach::User)));
    // A program for all users has settings in the profile as well.
    all.extend(
        group(&windows, machine, Reach::Machine)
            .into_iter()
            .chain(group(&user, machine, Reach::User))
            .map(|gone| Earlier { folder: None, reach: Reach::User, ..gone }),
    );
    all.retain(|gone| !names_of(&gone.title).iter().any(|name| there.contains(name)));
    all
}

/// The programs behind the missing files, once each. `places` are the folders programs are installed in.
fn group(gone: &Notes, places: &[PathBuf], reach: Reach) -> Vec<Earlier> {
    let mut all: BTreeMap<(String, String), Earlier> = BTreeMap::new();
    for (file, Started { title, maker }) in gone {
        let file = Path::new(file);
        // From Microsoft: parts of Windows, or of programs that share their folders with it.
        let of_microsoft = !maker.trim().is_empty() && makers_of(Some(maker)).is_empty();
        if of_microsoft || places::temp_root(file) {
            continue;
        }
        let installed = places.iter().find_map(|place| parts_below(file, place));
        // The folder in "Program Files" is a name of the program too: "7-Zip" for "7-Zip File Manager".
        let name = installed.as_deref().and_then(|parts| match parts {
            [first, ..] if SHARED.contains(&bare(first).as_str()) || bare(first).starts_with("windows") => None,
            [first, second, _, ..] if makers_of(Some(maker)).contains(&bare(first)) => Some(second),
            [first, _, ..] => Some(first),
            _ => None,
        });
        let folder = file.parent().filter(|folder| name.is_some() && folder.is_dir() && !holds_program(folder));
        // Without a maker only the folder itself is proof.
        let title = Some(title).filter(|title| !maker.trim().is_empty() && !title.to_lowercase().ends_with(".exe"));
        for title in name.into_iter().chain(title).filter(|title| !names_of(title).is_empty()) {
            let new = || Earlier { title: title.clone(), maker: maker.clone(), folder: None, reach };
            let entry = all.entry((bare(title), bare(maker))).or_insert_with(new);
            entry.folder = entry.folder.take().or_else(|| folder.map(Path::to_path_buf));
        }
    }
    all.into_values().collect()
}

/// `["Kestrel", "Tool", "tool.exe"]` for a file below a place.
fn parts_below(file: &Path, place: &Path) -> Option<Vec<String>> {
    let lower = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    if !lower(file).starts_with(lower(place)) {
        return None;
    }
    let parts = file.components().skip(place.components().count());
    Some(parts.map(|part| part.as_os_str().to_string_lossy().into_owned()).collect())
}

/// Surely gone: on a drive of this computer, and Windows says there is no such file. A stick or a server that is not
/// there now says nothing about the program on it.
fn is_gone(file: &Path) -> bool {
    const DRIVE_FIXED: u32 = 3;
    let text = file.to_string_lossy();
    let Some(root) = text.get(..3).filter(|root| root.ends_with(r":\")) else { return false };
    if file.components().any(|part| part == Component::ParentDir)
        || !fs::symlink_metadata(file).is_err_and(|e| e.kind() == ErrorKind::NotFound)
    {
        return false;
    }
    // SAFETY: the text lives during the call and ends with zero.
    unsafe { GetDriveTypeW(&HSTRING::from(root)) == DRIVE_FIXED }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{file_in, program};
    use super::*;

    fn note(title: &str, maker: &str) -> Started {
        Started { title: title.into(), maker: maker.into() }
    }

    #[test]
    fn the_notes_of_windows_are_read() {
        let mut notes = Notes::new();
        parse_launched(
            "C:\\a\\tool.exe|2026-05-24 22:12:57.079\r\nC:\\b\u{FFFD}\\x.exe|2026\r\nbroken\r\n",
            &mut notes,
        );
        let text = "time|3|%programfiles%\\tool\\t.exe|tool|kestrel gmbh|1.0|0006|PCA\r\ntime|3|short\r\n";
        parse_general(text, &|file| file.replace("%programfiles%", r"C:\Program Files"), &mut notes);
        let files: Vec<&str> = notes.keys().map(String::as_str).collect();
        assert_eq!(files, [r"C:\Program Files\tool\t.exe", r"C:\a\tool.exe"]);
        assert_eq!(notes[files[0]].maker, "kestrel gmbh");
    }

    #[test]
    fn both_sources_lead_to_the_same_id() {
        assert_eq!(id_of("Tool 2.0 (x64)", Some("Kestrel GmbH")), id_of("tool", Some("kestrel gmbh")));
        assert_ne!(id_of("Tool", Some("Kestrel")), id_of("Tool", Some("Heron")));
    }

    #[test]
    fn missing_files_become_programs() {
        let place = PathBuf::from(r"C:\Kestrel Test Programs");
        let notes = Notes::from([
            (r"C:\Kestrel Test Programs\Tool\bin.exe".to_owned(), note("Tool Viewer", "Heron GmbH")),
            (r"C:\Kestrel Test Programs\Heron\Player\p.exe".to_owned(), note("p.exe", "Heron GmbH")),
            (r"C:\Kestrel Test Programs\Common Files\x\y.exe".to_owned(), note("", "")),
            (r"C:\Kestrel Test Programs\Windows Thing\y.exe".to_owned(), note("", "")),
            (r"C:\Kestrel Test Programs\Other\y.exe".to_owned(), note("Other", "Microsoft Corporation")),
        ]);
        let titles: Vec<String> = group(&notes, &[place], Reach::User).into_iter().map(|gone| gone.title).collect();
        assert_eq!(titles, ["Player", "Tool", "Tool Viewer"]);
        assert!(is_gone(Path::new(r"C:\Kestrel Test Programs\Tool\bin.exe")));
        assert!(!is_gone(Path::new(r"\\server\x\y.exe")) && !is_gone(Path::new(r"C:\Windows\explorer.exe")));
    }

    #[test]
    fn the_folder_it_was_installed_in_is_offered_into_the_recycle_bin() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Tool");
        fs::create_dir(&folder).unwrap();
        file_in(&folder, ".ini");
        let run = |others: &[Program]| {
            let cx = Context::new();
            let search = Search::new(&cx, others);
            search.run(Area::Programs, "Surely Unknown Tool", Some("Kestrel GmbH"), Some(&folder), Reach::User)
        };
        let found = run(&[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].risk, found[0].ticked, found[0].count), (Risk::Touchy, false, 1));
        let sets = found[0].plan_files().unwrap();
        assert!(sets.len() == 1 && sets[0].folder == folder && sets[0].whole);
        assert!(sets[0].way == crate::finding::Way::Bin);
        assert!(run(&[program("Other", "Heron", Some(folder.clone()))]).is_empty(), "another program lives there");
        file_in(&folder, ".exe");
        assert!(run(&[]).is_empty(), "a folder for several programs that does not carry its name");
    }
}
