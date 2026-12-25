//! The folders and registry keys of programs that are gone from Windows, and the programs that went earlier.
//!
//! Two reaches: what belongs to this user, and what belongs to the computer. For the second one every program must be kept
//! from deciding what goes with administrator rights. It can write to the profile and its registry. It can also start a
//! file with any title and maker, and Windows writes both down. But it cannot put a file into "Program Files". So there
//! only the folders on the way to a file count that lay in "Program Files", and that only Windows wrote down.

use super::super::windows::{entry, expand};
use super::{
    Gone, Named, SHARED, There, bare, folders_in, holds_program, in_place, is_exe, is_used, makers_of, named, names_of,
    of_folders, without_maker,
};
use crate::context::{self, Context};
use crate::finding::{Area, Change, Finding, Part, Plan, Risk};
use crate::orphans::win::key::Key;
use crate::places;
use crate::programs::{Kind, Program};
use crate::sweep;
use crate::text::t;
use ::windows::Win32::Storage::FileSystem::GetDriveTypeW;
use ::windows::core::HSTRING;
use std::cell::RefCell;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::thread;

/// So many files are looked for at the same time.
const THREADS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    User,
    Machine,
}

/// Folders and keys in which every program has its own, with what is in them.
struct Places {
    folders: Vec<(PathBuf, Vec<Named>)>,
    /// Those of them in which programs are installed
    programs: Vec<PathBuf>,
    keys: Vec<(&'static str, Vec<Named>)>,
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
        let keys = keys.iter().map(|root| (*root, named(keys_in(root)))).collect();
        Self { keys, ..Self::in_folders(cx, folders(data), folders(programs)) }
    }

    fn in_folders(cx: &Context, data: Vec<PathBuf>, programs: Vec<PathBuf>) -> Self {
        let all = data.into_iter().chain(programs.iter().cloned());
        let folders = all.map(|place| (place.clone(), named(folders_in(cx, &place)))).collect();
        Self { folders, programs, keys: Vec::new() }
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
    /// The answers of [`holds_program`]
    held: RefCell<HashMap<PathBuf, bool>>,
}

/// A program that is gone, with everything we know about it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Lost {
    title: String,
    maker: String,
    /// All its titles, see [`names_of`]
    names: Vec<String>,
    /// The names of its own folders below the places where programs are installed
    own: Vec<String>,
    /// The folders it was installed in, if they are still there
    folders: Vec<PathBuf>,
    /// The files that say so, because they are missing
    missing: Vec<PathBuf>,
    /// Its key in the list of programs, gone too
    entry: Option<String>,
}

impl Lost {
    fn new(title: &str, maker: &str) -> Self {
        Self { title: title.to_owned(), maker: maker.trim().to_owned(), names: names_of(title), ..Self::default() }
    }

    fn maker(&self) -> Option<&str> {
        (!self.maker.is_empty()).then_some(&self.maker)
    }

    /// The same for "Tool 2.0 (x64)" by "Kestrel GmbH" in the list of programs and "tool" by "kestrel gmbh" in the notes
    /// of Windows, so the helper finds it again.
    fn id(&self) -> String {
        let last = |names: Vec<String>| names.into_iter().last().unwrap_or_default();
        format!("leftover:{}|{}", last(names_of(&self.title)), last(makers_of(self.maker())))
    }

    fn add(&mut self, other: Lost) {
        fn join<T: PartialEq>(all: &mut Vec<T>, more: Vec<T>) {
            for one in more {
                if !all.contains(&one) {
                    all.push(one);
                }
            }
        }
        join(&mut self.names, other.names);
        join(&mut self.own, other.own);
        join(&mut self.folders, other.folders);
        join(&mut self.missing, other.missing);
    }

    /// Its titles with and without the maker
    fn all_names(&self) -> Vec<String> {
        [&self.names[..], &without_maker(&self.names, &makers_of(self.maker()))].concat()
    }
}

impl<'a> Search<'a> {
    fn new(cx: &'a Context, others: &'a [Program]) -> Self {
        let places = |reach| Places::of(cx, reach);
        Self {
            cx,
            others,
            there: There::of(others),
            user: places(Reach::User),
            machine: places(Reach::Machine),
            taken: RefCell::default(),
            held: RefCell::default(),
        }
    }

    fn places(&self, reach: Reach) -> &Places {
        if reach == Reach::User { &self.user } else { &self.machine }
    }

    fn is_new(&self, what: &str) -> bool {
        self.taken.borrow_mut().insert(what.to_lowercase())
    }

    fn holds(&self, folder: &Path) -> bool {
        if let Some(known) = self.held.borrow().get(folder) {
            return *known;
        }
        let holds = holds_program(folder);
        self.held.borrow_mut().insert(folder.to_path_buf(), holds);
        holds
    }

    /// The findings for one program.
    fn run(&self, area: Area, lost: &Lost, reach: Reach) -> Vec<Finding> {
        let gone = Gone::new(lost.names.clone(), &lost.own, lost.maker(), &self.there);
        let id = format!("{}#{}", lost.id(), if reach == Reach::User { "user" } else { "computer" });
        let all = self.places(reach).folders.iter();
        let mut folders: Vec<PathBuf> = all.flat_map(|(place, there)| in_place(self.cx, place, there, &gone)).collect();
        folders.retain(|folder| !self.holds(folder));
        // Some name "D:\Games" or a folder with documents as theirs. So it has to be their own as far as anybody can see.
        let names = lost.all_names();
        let is_own = |folder: &&PathBuf| self.own_name(folder, &names).is_some() && !self.holds(folder);
        for installed in lost.folders.iter().filter(is_own) {
            if !folders.iter().any(|other| installed.starts_with(other)) {
                folders.retain(|other| !other.starts_with(installed));
                folders.push(installed.clone());
            }
        }
        folders.retain(|folder| !is_used(folder, self.others) && self.is_new(&folder.to_string_lossy()));
        // Windows notes the titles in lower case. On the disk the name is written properly.
        let written = folders.iter().filter_map(|folder| folder.file_name()?.to_str());
        let same = |written: &&str| bare(written) == bare(&lost.title);
        let title = written.into_iter().find(same).unwrap_or(&lost.title).to_owned();
        let mut found = of_folders(self.cx, &format!("{id}-folders"), area, &title, folders);
        found.extend(self.keys(&format!("{id}-keys"), area, &title, (&gone, lost), reach));
        found
    }

    fn keys(&self, id: &str, area: Area, title: &str, (gone, lost): (&Gone, &Lost), reach: Reach) -> Option<Finding> {
        let mut keys = Vec::new();
        for (root, there) in &self.places(reach).keys {
            let below = |name: &str| keys_in(&format!(r"{root}\{name}"));
            keys.extend(gone.find(there, &below).iter().map(|hit| format!(r"{root}\{}", hit.join(r"\"))));
        }
        keys.retain(|key| self.is_new(key));
        // Only while the program is still gone: neither its files nor its entry may be there again.
        let change = |key: String| {
            let entry = lost.entry.iter().cloned().collect();
            let change = sweep::if_still_with(Change::RegKey { key: key.clone() }, lost.missing.clone(), entry);
            Some((Part::new(key, 0), change.ok()?))
        };
        let (parts, changes): (Vec<_>, Vec<_>) = keys.into_iter().filter_map(change).unzip();
        if changes.is_empty() {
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
            Plan::Changes(changes),
        );
        finding.admin = reach == Reach::Machine;
        Some(finding.measured(0, parts.len() as u64, parts))
    }
}

/// What `program` left behind, right after it was removed.
pub(in crate::programs) fn of(cx: &Context, program: &Program, others: &[Program]) -> Vec<Finding> {
    let search = Search::new(cx, others);
    let mut lost = Lost::new(&program.title, program.publisher.as_deref().unwrap_or_default());
    // Windows clears away the folder of a Store app itself.
    let folder = program.folder.clone().filter(|_| program.kind != Kind::Store);
    let mut names = lost.all_names();
    lost.own.extend(folder.as_deref().and_then(|folder| search.own_name(folder, &names)));
    lost.entry = entry(&program.id);
    let (admin, own): (Vec<PathBuf>, _) = folder.into_iter().partition(|folder| places::needs_admin(folder));
    lost.folders = own;
    let mut found = search.run(Area::Programs, &lost, Reach::User);
    if !context::is_elevated() {
        // The helper with administrator rights searches again and has nothing but the notes of Windows. So nothing is
        // offered here that it would not find.
        names.extend(lost.own.iter().map(|name| bare(name)));
        let is_it = |gone: &Lost| {
            gone.names.iter().any(|name| names.contains(name))
                || gone.folders.iter().any(|one| admin.iter().any(|folder| places::same(folder, one)))
        };
        let (_, machine) = earlier(&search);
        for gone in machine.iter().filter(|gone| is_it(gone)) {
            found.extend(search.run(Area::Programs, gone, Reach::Machine));
        }
    } else if ["program:setup:hklm", "program:msi:hklm"].iter().any(|start| program.id.starts_with(start)) {
        // Only administrators could write this entry.
        lost.folders = admin;
        found.extend(search.run(Area::Programs, &lost, Reach::Machine));
    }
    found
}

/// Programs that were removed earlier: started once, and now their file is gone.
pub(in crate::programs) fn old(cx: &Context, others: &[Program], found: &(dyn Fn(Finding) + Sync)) {
    let search = Search::new(cx, others);
    let (user, machine) = earlier(&search);
    for (all, reach) in [(machine, Reach::Machine), (user, Reach::User)] {
        all.iter().flat_map(|lost| search.run(Area::Orphans, lost, reach)).for_each(found);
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

/// What Windows itself writes down about started programs. Only the system can write there, everybody can read it.
/// Windows 10 has the first one, 11 both. It is written when the computer shuts down.
fn notes_of_windows(cx: &Context) -> Notes {
    const SEEN: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\AppCompatCache";
    let mut notes = Notes::new();
    let seen = Key::open(SEEN).and_then(|key| key.value("AppCompatCache")).map(|value| value.data).unwrap_or_default();
    parse_seen(&seen, &mut notes);
    let folder = Path::new(&cx.var("SystemRoot").unwrap_or_default()).join(r"appcompat\pca");
    let read = |name: &str| fs::read(folder.join(name)).unwrap_or_default();
    parse_launched(&String::from_utf8_lossy(&read("PcaAppLaunchDic.txt")), &mut notes);
    for name in ["PcaGeneralDb0.txt", "PcaGeneralDb1.txt"] {
        let units: Vec<u16> = read(name).as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        parse_general(&String::from_utf16_lossy(&units), &|path| expand(cx, path), &mut notes);
    }
    notes
}

/// The size of the head stands at its start. Then `10ts`, a checksum, the length of the rest, and in the rest the length
/// of the path, the path (`\C:\…\tool.exe`) and more.
fn parse_seen(data: &[u8], notes: &mut Notes) {
    let number = |at: usize| Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?) as usize);
    let mut at = number(0).unwrap_or_default();
    while data.get(at..at + 4) == Some(b"10ts") {
        let Some(rest) = number(at + 8).and_then(|len| data.get(at + 12..)?.get(..len)) else { return };
        at += 12 + rest.len();
        let Some((len, rest)) = rest.split_first_chunk() else { continue };
        let Some(path) = rest.get(..usize::from(u16::from_le_bytes(*len))) else { continue };
        let units: Vec<u16> = path.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        // Apps from the Store have no path here.
        if let Ok(path) = String::from_utf16(&units)
            && path.to_ascii_lowercase().ends_with(".exe")
        {
            notes.entry(path.trim_start_matches('\\').to_owned()).or_default();
        }
    }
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

/// Where a program was installed, read from the way to one of its files.
struct Spot {
    /// The names of its folder below the place: `["Tool"]`, or `["Kestrel", "Tool"]` when the first is of the maker
    way: Vec<String>,
    place: PathBuf,
}

impl Spot {
    fn name(&self) -> &str {
        self.way.last().map_or("", |name| name)
    }

    fn below(&self, place: &Path) -> PathBuf {
        self.way.iter().fold(place.to_path_buf(), |path, name| path.join(name))
    }
}

/// `None` for folders of Windows, of Microsoft or of many programs. The second folder only counts when it surely is one of
/// several programs: with the maker in front, or when it repeats the name in front ("Kestrel\Kestrel Player"). "Tool\bin"
/// is no program.
fn spot(folder: &Path, place: &Path, maker: &str) -> Option<Spot> {
    let mut way = parts_below(folder, place)?;
    let first = bare(way.first()?);
    if SHARED.contains(&first.as_str()) || first.starts_with("windows") || first.starts_with("microsoft") {
        return None;
    }
    let is_program = |second: &String| {
        makers_of(Some(maker)).contains(&first)
            || bare(second).strip_prefix(&first).is_some_and(|rest| !rest.is_empty())
    };
    way.truncate(if way.get(1).is_some_and(is_program) { 2 } else { 1 });
    Some(Spot { way, place: place.to_path_buf() })
}

impl Search<'_> {
    fn all_places(&self) -> impl Iterator<Item = &PathBuf> {
        self.machine.programs.iter().chain(&self.user.programs)
    }

    /// The name of the folder it was installed in, if that is its own: it lies directly in one of the places, or it is
    /// called like the program.
    fn own_name(&self, folder: &Path, names: &[String]) -> Option<String> {
        let name = folder.file_name()?.to_str()?;
        let direct = || self.all_places().any(|place| folder.parent().is_some_and(|above| places::same(above, place)));
        (names.contains(&bare(name)) || direct()).then(|| name.to_owned())
    }

    /// A single file may be missing while the program is still there: an update left it out. So nothing below its folder
    /// may hold a program any more, wherever programs are installed. In a folder of the maker others do not matter, as
    /// long as they surely have nothing to do with this one.
    fn lives(&self, spot: &Spot, names: &[String]) -> bool {
        self.all_places().any(|place| {
            let front = place.join(&spot.way[0]);
            let apart = || {
                spot.way.len() > 1
                    && names.contains(&bare(spot.name()))
                    && !self.holds(&spot.below(place))
                    && self.is_of_several(&front)
            };
            self.holds(&front) && !apart()
        })
    }

    /// Is this a folder with several programs of one maker? Then each has a folder of its own, and the list of programs
    /// names it. A program right in here, or one nobody knows, may use what lies beside it: `Tool\tool.exe` needs
    /// `Tool\helper`, and so does `Tool\bin\tool.exe`.
    fn is_of_several(&self, folder: &Path) -> bool {
        let is_known = |inside: &Path| {
            self.others.iter().filter_map(|other| other.folder.as_deref()).any(|theirs| places::same(theirs, inside))
        };
        let inside = self.cx.listing(folder);
        // One that may not be read looks empty.
        !inside.is_empty()
            && inside.iter().all(|entry| {
                let path = folder.join(&entry.name);
                if !entry.is_dir {
                    return !is_exe(&entry.name);
                }
                let is_shared = SHARED.contains(&bare(&entry.name.to_string_lossy()).as_str());
                !self.holds(&path) || (is_known(&path) && !is_shared)
            })
    }

    /// The programs behind the missing files, once each.
    fn lost(&self, notes: &Notes, reach: Reach, all: &mut BTreeMap<String, Lost>) {
        for (file, Started { title, maker }) in notes {
            let path = Path::new(file);
            // From Microsoft: parts of Windows, or of programs that share their folders with it.
            let of_microsoft = !maker.trim().is_empty() && makers_of(Some(maker)).is_empty();
            if of_microsoft {
                continue;
            }
            // Without a maker only the folder is proof.
            let title = Some(title).filter(|title| !maker.trim().is_empty() && !title.to_lowercase().ends_with(".exe"));
            let places =
                self.all_places().filter(|place| reach == Reach::User || self.machine.programs.contains(place));
            let spot = path.parent().and_then(|folder| places.into_iter().find_map(|place| spot(folder, place, maker)));
            let mut found = Vec::new();
            if let Some(spot) = &spot {
                let stem = path.file_stem().map(|stem| stem.to_string_lossy()).unwrap_or_default();
                let mut names = title.map(|title| names_of(title)).unwrap_or_default();
                names.extend(without_maker(&names, &makers_of(Some(maker))));
                names.push(bare(&stem));
                if self.lives(spot, &names) {
                    continue;
                }
                let alone = spot.way.len() == 1;
                let front = if alone { "" } else { &spot.way[0] };
                let mut lost = Lost::new(spot.name(), if reach == Reach::User { maker } else { front });
                lost.own = if alone { spot.way.clone() } else { Vec::new() };
                lost.missing = vec![path.to_path_buf()];
                // What is not there any more, or belongs to the other reach, is only a name.
                let folder = spot.below(&spot.place);
                lost.folders
                    .extend(Some(folder).filter(|f| self.places(reach).programs.contains(&spot.place) && f.is_dir()));
                found.push(lost);
            }
            if let Some(title) = title.filter(|_| reach == Reach::User) {
                found.push(Lost { missing: vec![path.to_path_buf()], ..Lost::new(title, maker) });
            }
            for lost in found.into_iter().filter(|lost| !lost.names.is_empty()) {
                match all.entry(lost.id()) {
                    Entry::Vacant(free) => _ = free.insert(lost),
                    Entry::Occupied(mut known) => known.get_mut().add(lost),
                }
            }
        }
    }
}

/// What went earlier and may have left something for this user, and for the computer.
fn earlier(search: &Search) -> (Vec<Lost>, Vec<Lost>) {
    // Thousands of files, and each one is a question to the disk.
    let split = |notes: Notes| -> (Notes, Notes) {
        let mut files: Vec<_> = notes.into_iter().collect();
        let size = files.len().div_ceil(THREADS).max(1);
        thread::scope(|scope| {
            let mut parts = Vec::new();
            while !files.is_empty() {
                let part = files.split_off(files.len().saturating_sub(size));
                parts
                    .push(scope.spawn(|| part.into_iter().partition::<Notes, _>(|(file, _)| is_gone(Path::new(file)))));
            }
            let (mut gone, mut there) = (Notes::new(), Notes::new());
            for part in parts {
                let (more_gone, more_there) = part.join().expect("looking for a file does not crash");
                gone.extend(more_gone);
                there.extend(more_there);
            }
            (gone, there)
        })
    };
    let ((mut user, user_there), (mut windows, windows_there)) =
        (split(notes_of_user()), split(notes_of_windows(search.cx)));
    // Also what is only started and has no entry, such as a portable one: its name proves nothing about another copy.
    // The setup of a program carries the same title and often stays in the downloads.
    let name = |file: &String| file.rsplit('\\').next().unwrap_or_default().to_lowercase();
    let live = user_there.iter().chain(&windows_there);
    let is_setup = |text: &str| ["setup", "install"].iter().any(|word| text.to_lowercase().contains(word));
    let programs = live.clone().filter(|(file, started)| !is_setup(&name(file)) && !is_setup(&started.title));
    let there: HashSet<String> = programs.flat_map(|(_, started)| names_of(&started.title)).collect();
    // The same file somewhere else: the program was updated or has moved.
    let files: HashSet<String> = live.map(|(file, _)| name(file)).collect();
    for notes in [&mut user, &mut windows] {
        // What ran from a temp folder was a setup.
        notes.retain(|file, _| !files.contains(&name(file)) && !places::temp_root(Path::new(file)));
    }
    let (mut own, mut machine) = (BTreeMap::new(), BTreeMap::new());
    search.lost(&windows, Reach::Machine, &mut machine);
    // A program for all users has settings in the profile as well.
    search.lost(&windows, Reach::User, &mut own);
    search.lost(&user, Reach::User, &mut own);
    let is_gone = |lost: &Lost| !lost.names.iter().any(|name| there.contains(name));
    (own.into_values().filter(is_gone).collect(), machine.into_values().filter(is_gone).collect())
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
    use crate::journal::Journal;
    use crate::progress::Progress;
    use crate::sweep::registry::{self, SavedKey};
    use crate::sweep::rights;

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

    /// Laid out like Windows does it: a head, then the entries. One is cut off, one is no program.
    #[test]
    fn the_list_of_seen_programs_is_read() {
        let entry = |path: &str| -> Vec<u8> {
            let path: Vec<u8> = path.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let rest = [&(path.len() as u16).to_le_bytes()[..], &path, &[7; 12]].concat();
            [&b"10ts"[..], &[1; 4], &(rest.len() as u32).to_le_bytes(), &rest].concat()
        };
        let head = [&52u32.to_le_bytes()[..], &[0; 48]].concat();
        let last = entry(r"\C:\cut\off.exe");
        let entries = [entry(r"\C:\a\tool.EXE"), entry("00000000\tApp\tx"), last[..20].to_vec()];
        let mut notes = Notes::new();
        parse_seen(&[head, entries.concat()].concat(), &mut notes);
        assert_eq!(notes.into_keys().collect::<Vec<_>>(), [r"C:\a\tool.EXE"]);
        for odd in [&[][..], &[255; 4], &52u32.to_le_bytes()] {
            parse_seen(odd, &mut Notes::new());
        }
    }

    #[test]
    fn both_sources_lead_to_the_same_id() {
        let id = |title, maker| Lost::new(title, maker).id();
        assert_eq!(id("Tool 2.0 (x64)", "Kestrel GmbH"), id("tool", "kestrel gmbh"));
        assert_ne!(id("Tool", "Kestrel"), id("Tool", "Heron"));
    }

    /// A search that looks for programs only below `dir`: `all` for everybody, `own` for this user.
    fn search<'a>(cx: &'a Context, others: &'a [Program], dir: &Path) -> Search<'a> {
        let places = |name: &str| Places::in_folders(cx, vec![dir.join("data")], vec![dir.join(name)]);
        Search { user: places("own"), machine: places("all"), ..Search::new(cx, others) }
    }

    fn lost(search: &Search, notes: &[(PathBuf, Started)], reach: Reach) -> Vec<Lost> {
        let notes = notes.iter().map(|(file, started)| (file.display().to_string(), started.clone())).collect();
        let mut all = BTreeMap::new();
        search.lost(&notes, reach, &mut all);
        all.into_values().collect()
    }

    fn titles(all: &[Lost]) -> Vec<&str> {
        all.iter().map(|lost| lost.title.as_str()).collect()
    }

    #[test]
    fn missing_files_become_programs() {
        let (dir, cx) = (tempfile::tempdir().unwrap(), Context::new());
        let search = search(&cx, &[], dir.path());
        let all = |path: &str| dir.path().join("all").join(path);
        let notes = [
            (all(r"Tool\bin\bin.exe"), note("Tool Viewer", "Heron GmbH")),
            (all(r"Heron\Player\p.exe"), note("p.exe", "Heron GmbH")),
            (all(r"Merlin\Merlin Unlocker\u.exe"), note("", "")),
            (all(r"Common Files\x\y.exe"), note("", "")),
            (all(r"Windows Thing\y.exe"), note("", "")),
            (all(r"Other\y.exe"), note("Other", "Microsoft Corporation")),
        ];
        assert_eq!(titles(&lost(&search, &notes, Reach::User)), ["Merlin Unlocker", "Player", "Tool Viewer", "Tool"]);
        assert!(is_gone(Path::new(r"C:\Kestrel Test Programs\Tool\bin.exe")));
        assert!(!is_gone(Path::new(r"\\server\x\y.exe")) && !is_gone(Path::new(r"C:\Windows\explorer.exe")));
    }

    /// Every program can start a file that calls itself like another one, and Windows writes that down.
    #[test]
    fn for_the_computer_only_folders_in_program_files_count() {
        let (dir, cx) = (tempfile::tempdir().unwrap(), Context::new());
        let search = search(&cx, &[], dir.path());
        let victim = || note("Policies Store", "Victim Vendor");
        let notes = [
            (dir.path().join(r"profile\x.exe"), victim()),
            (dir.path().join(r"own\Tool\x.exe"), victim()),
            (dir.path().join(r"all\Tool\x.exe"), victim()),
        ];
        let found = lost(&search, &notes, Reach::Machine);
        assert_eq!(titles(&found), ["Tool"]);
        assert_eq!(
            (found[0].maker.as_str(), &found[0].names[..], &found[0].own[..]),
            ("", &["tool".into()][..], &["Tool".into()][..])
        );
    }

    #[test]
    fn a_missing_file_says_nothing_while_its_program_is_there() {
        let (dir, cx) = (tempfile::tempdir().unwrap(), Context::new());
        let all = dir.path().join("all");
        let make = |folder: &str, ending: &str| {
            fs::create_dir_all(all.join(folder)).unwrap();
            file_in(&all.join(folder), ending);
        };
        for folder in [r"Bar\plugins", r"Bar\Bar Helper", r"Heron\plugins", r"Heron\helper", r"Kite\helper"] {
            make(folder, ".dll");
        }
        // The program lies in front of its parts, or beside them.
        for folder in ["Bar", "Heron", r"Kite\bin"] {
            make(folder, ".exe");
        }
        let notes = [
            (all.join(r"Bar\plugins\helper.exe"), note("Helper", "Bar Inc.")),
            (all.join(r"Bar\Bar Helper\Bar Helper.exe"), note("", "")),
            (all.join(r"Heron\plugins\helper.exe"), note("Helper", "Heron Inc.")),
            (all.join(r"Heron\helper\helper.exe"), note("Helper", "Heron Inc.")),
            (all.join(r"Kite\helper\helper.exe"), note("Kite Helper", "Kite Inc.")),
        ];
        // Many entries name no folder, or the one in front.
        for folder in [None, Some(all.join("Kite")), Some(all.join(r"Kite\bin"))] {
            let others = [program("Heron", "Heron Inc.", None), program("Kite", "Kite Inc.", folder)];
            let search = search(&cx, &others, dir.path());
            for reach in [Reach::Machine, Reach::User] {
                assert_eq!(titles(&lost(&search, &notes, reach)), [""; 0]);
            }
        }
    }

    /// The folder belongs to the maker, and every program has its own in it.
    #[test]
    fn a_program_is_gone_while_others_of_its_maker_are_there() {
        let (dir, cx) = (tempfile::tempdir().unwrap(), Context::new());
        let [other, player] = ["Other", "Player"].map(|name| dir.path().join("all").join("Heron").join(name));
        for (folder, ending) in [(&other, ".exe"), (&player, ".dll")] {
            fs::create_dir_all(folder).unwrap();
            file_in(folder, ending);
        }
        let notes = [(player.join("p.exe"), note("Heron Player", "Heron Inc."))];
        let others = |folder| [program("Heron Other", "Heron Inc.", folder)];
        let known = others(Some(other.clone()));
        let found = lost(&search(&cx, &known, dir.path()), &notes, Reach::Machine);
        assert_eq!((titles(&found), &found[0].folders), (vec!["Player"], &vec![player.clone()]));
        assert_eq!(found[0].missing, [player.join("p.exe")]);
        let unknown = others(None);
        assert!(lost(&search(&cx, &unknown, dir.path()), &notes, Reach::Machine).is_empty(), "may be a part of it");
    }

    /// It lay in a folder of its own, and its data has the same name. No maker is needed for that.
    #[test]
    fn data_that_is_called_like_the_folder_of_the_program_is_found() {
        let (dir, cx) = (rights::test_dir(), Context::new());
        for folder in ["data\\Kestrel", "data\\Heron", "data\\kestrelx"] {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
            file_in(&dir.path().join(folder), ".json");
        }
        let notes = [(dir.path().join(r"own\kestrel\k.exe"), note("", ""))];
        let run = |others: &[Program]| {
            let search = search(&cx, others, dir.path());
            let found: Vec<Finding> = lost(&search, &notes, Reach::User)
                .iter()
                .flat_map(|one| search.run(Area::Orphans, one, Reach::User))
                .collect();
            let sets = found.iter().flat_map(|one| one.plan_files().unwrap());
            (found.first().map(|one| one.title.en.clone()), sets.map(|set| set.folder.clone()).collect::<Vec<_>>())
        };
        let (title, folders) = run(&[]);
        assert_eq!(folders, [dir.path().join(r"data\Kestrel")]);
        assert_eq!(title.as_deref(), Some("Leftovers of Kestrel"), "written like on the disk");
        assert!(run(&[program("Kestrel Pro", "Heron", None)]).1.is_empty(), "may use the same folder");
        file_in(&dir.path().join(r"data\Kestrel"), ".exe");
        assert!(run(&[]).1.is_empty(), "a portable program");
    }

    #[test]
    fn the_folder_it_was_installed_in_is_offered_into_the_recycle_bin() {
        let dir = rights::test_dir();
        // Somebody named the folder with his documents as the one to install in.
        let [folder, documents] = ["Unknown Tool", "Daten"].map(|name| dir.path().join(name));
        for folder in [&folder, &documents] {
            fs::create_dir(folder).unwrap();
            file_in(folder, ".docx");
        }
        let run = |others: &[Program]| {
            let cx = Context::new();
            let search = Search::new(&cx, others);
            let lost = Lost {
                folders: vec![folder.clone(), documents.clone()],
                ..Lost::new("Kestrel Unknown Tool", "Kestrel GmbH")
            };
            search.run(Area::Programs, &lost, Reach::User)
        };
        let found = run(&[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].risk, found[0].ticked, found[0].count), (Risk::Touchy, false, 1));
        let sets = found[0].plan_files().unwrap();
        assert!(sets.len() == 1 && sets[0].folder == folder && sets[0].whole);
        assert!(sets[0].way == crate::finding::Way::Bin);
        assert!(run(&[program("Other", "Heron", Some(folder.clone()))]).is_empty(), "another program lives there");
        file_in(&folder, ".exe");
        assert!(run(&[]).is_empty(), "it may still be used");
    }

    /// Really, on a throwaway machine: what a program for everybody left goes, and the key comes back from the history.
    #[test]
    fn system_leftovers_of_the_computer_are_removed() {
        if !(context::is_elevated() && std::env::var("CLEANER_SYSTEM_TESTS").is_ok_and(|on| on == "1")) {
            return;
        }
        let cx = Context::new();
        let maker = format!("Kestrel{}", crate::journal::new_run());
        let folder = PathBuf::from(cx.var("ProgramFiles").unwrap()).join(&maker).join("Tool");
        crate::sweep::old_fixture(&folder.join("logs").join("a.txt"), b"left");
        let key = format!(r"HKLM\Software\{maker}\Tool");
        let value = crate::finding::RegData { kind: 1, data: vec![b'x', 0, 0, 0] };
        let saved = SavedKey { key: key.clone(), values: vec![("Path".into(), value)], rights: None };
        registry::restore(&[saved]).unwrap();
        let gone = Program {
            id: format!("program:setup:hklm:{maker}"),
            ..program(&format!("{maker} Tool"), &format!("{maker} Inc."), Some(folder.clone()))
        };

        let found = of(&cx, &gone, &[]);
        assert!(found.len() == 2 && found.iter().all(|one| one.admin && one.risk == Risk::Touchy && !one.ticked));
        let history = rights::test_dir();
        let journal = Journal::at(history.path().join("history"), true);
        let report = sweep::sweep(&found, &journal, &Progress::new());
        assert!(report.open.is_empty() && report.done.len() == 2, "{:?}", report.open);
        assert!(!folder.exists() && registry::is_there(&key) == Ok(false));

        // Installed again since the search: then all of it stays.
        journal.undo(report.run);
        assert_eq!(registry::is_there(&key), Ok(true));
        crate::sweep::old_fixture(&folder.join("a.txt"), b"left");
        let found = of(&cx, &gone, &[]);
        assert_eq!(found.len(), 2);
        crate::sweep::old_fixture(&folder.join("tool.exe"), b"back");
        let entry = SavedKey { key: entry(&gone.id).unwrap(), ..SavedKey::default() };
        registry::restore(std::slice::from_ref(&entry)).unwrap();
        let report = sweep::sweep(&found, &journal, &Progress::new());
        assert!(report.done.is_empty() && report.open.len() == 2, "{:?}", report.done);
        assert!(folder.join("a.txt").exists() && registry::is_there(&key) == Ok(true));
        for key in [entry.key, format!(r"HKLM\Software\{maker}")] {
            registry::delete_tree(&registry::tree(&key).unwrap().unwrap()).unwrap();
        }
    }
}
