//! What programs register for file types, menus and COM, all below `Software\Classes`.

use super::entries::without_index;
use super::key::Key;
use super::{Computer, Hit, share};
use crate::finding::Change;
use crate::orphans::command::{Missing, Probe, missing_file, missing_path, missing_program};
use crate::sweep::registry;
use std::collections::{BTreeMap, HashSet};
use std::thread;

/// Of the computer and of this user. What the user has goes first in Windows.
pub const ROOTS: &[(&str, bool)] = &[(r"HKLM\SOFTWARE\Classes", true), (r"HKCU\Software\Classes", false)];

/// Where an entry shows up for every file, folder or drive. Those for one file type stand below
/// `SystemFileAssociations`.
const PLACES: &[&str] = &[
    "*",
    "AllFilesystemObjects",
    "DesktopBackground",
    "Directory",
    r"Directory\Background",
    "Drive",
    "Folder",
    "LibraryFolder",
    r"LibraryFolder\Background",
];

/// An entry in a menu: its key, its name, and whether it belongs to the computer.
struct Entry {
    entry: Key,
    key: String,
    name: String,
    /// Such as `Directory`
    place: String,
    admin: bool,
}

impl Entry {
    /// Many programs have the same name in several places.
    fn title(&self) -> String {
        format!("{} ({})", self.name, self.place)
    }
}

/// All entries in the menus below `list`, such as `shell`.
fn menu(list: &str) -> Vec<Entry> {
    let mut all = Vec::new();
    for &(root, admin) in ROOTS {
        let Some(classes) = Key::open(root) else { continue };
        let types = classes.child("SystemFileAssociations").map(|key| key.names()).unwrap_or_default();
        let types = types.into_iter().map(|name| format!(r"SystemFileAssociations\{name}"));
        for place in PLACES.iter().map(|place| (*place).to_owned()).chain(types) {
            let path = format!(r"{place}\{list}");
            let Some(entries) = classes.child(&path) else { continue };
            all.extend(entries.names().into_iter().filter_map(|name| {
                Some(Entry {
                    entry: entries.child(&name)?,
                    key: format!(r"{root}\{path}\{name}"),
                    name,
                    place: place.clone(),
                    admin,
                })
            }));
        }
    }
    all
}

/// The entries that a library draws, each with the number of its class.
fn handlers() -> impl Iterator<Item = (Entry, String)> {
    let all = [r"shellex\ContextMenuHandlers", r"shellex\DragDropHandlers"].into_iter().flat_map(menu);
    all.filter_map(|entry| {
        // The number stands in the value, or the entry itself is called so.
        let class = entry.entry.text("").filter(|class| is_class(class)).unwrap_or_else(|| entry.name.clone());
        is_class(&class).then_some((entry, class))
    })
}

pub fn context_menu(computer: &Computer) -> Vec<Hit> {
    let mut hits = Vec::new();
    for entry in menu("shell") {
        if let Some(missing) = dead_verb(&entry.entry, computer, entry.admin) {
            hits.push(Hit::new(&entry.title(), missing, Change::RegKey { key: entry.key }, entry.admin));
        }
    }
    // The class goes together with its entry. Without it nobody could tell any more that the entry is dead.
    let mut classes = BTreeMap::new();
    for (entry, class) in handlers() {
        if let Some(missing) = dead_handler(computer, &class) {
            // The class may be registered again elsewhere, and then the entry works.
            let keys = class_lists().map(|(key, _)| format!(r"{key}\{class}")).collect();
            let change = Change::RegKey { key: entry.key.clone() };
            hits.push(Hit { keys, ..Hit::new(&entry.title(), missing.clone(), change, entry.admin) });
            classes.insert(class.to_uppercase(), missing);
        }
    }
    for (class, missing) in classes {
        for (key, admin) in class_lists() {
            let key = format!(r"{key}\{class}");
            if Key::open(&key).is_some() {
                hits.push(Hit::new(&class, missing.clone(), Change::RegKey { key }, admin));
            }
        }
    }
    hits
}

/// The missing programs of a command such as `shell\open`. `None` as well when the entry works in another way.
fn dead_verb(verb: &Key, computer: &Computer, admin: bool) -> Option<Missing> {
    // First what settles nearly all of them: the program is there.
    let command = verb.child("command")?;
    let mut missing = missing_program(&command.text("")?, &computer.probe(admin))?;
    let elsewhere = registry::OTHER_WAYS.iter().any(|name| verb.value(name).is_some());
    if elsewhere || command.value("DelegateExecute").is_some() {
        return None;
    }
    // A class that takes the files. As a rule it is in the same program.
    if let Some(drop) = verb.child("DropTarget") {
        // All types of a program name the same one.
        let class = drop.text("Clsid")?;
        let known = || computer.classes.lock().unwrap_or_else(|e| e.into_inner());
        let asked = known().get(&class).cloned();
        let dead = asked.unwrap_or_else(|| {
            // Its class may have gone before, for example with the finding about those.
            let dead = if is_nowhere(&class) { Some(Vec::new()) } else { dead_handler(computer, &class) };
            known().insert(class, dead.clone());
            dead
        });
        missing.extend(dead?);
    }
    Some(missing)
}

/// What stands below `shell` in the key of a program or a file type.
#[derive(Default)]
struct Verbs {
    /// Names of the entries whose program is missing, and where it was
    dead: Vec<(String, Missing)>,
    /// At least one other is there
    alive: bool,
}

impl Verbs {
    fn of(shell: &Key, computer: &Computer, admin: bool) -> Self {
        let mut verbs = Self::default();
        for name in shell.names() {
            match shell.child(&name).and_then(|verb| dead_verb(&verb, computer, admin)) {
                Some(missing) => verbs.dead.push((name, missing)),
                None => verbs.alive = true,
            }
        }
        verbs
    }

    fn all_missing(&self) -> Missing {
        self.dead.iter().flat_map(|(_, missing)| missing.clone()).collect()
    }
}

/// A file type or a kind of link (`Player.mp3`, `player://`) in one of the roots.
struct Kind {
    root: &'static str,
    admin: bool,
    name: String,
    key: Key,
    verbs: Verbs,
}

/// An ending names a type, for "Open with".
struct Suggestion {
    /// The list of the ending
    key: String,
    ending: String,
    name: String,
    admin: bool,
}

enum Class {
    Kind(Kind),
    Suggestions(Vec<Suggestion>),
}

const EXPLORER: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";

/// All types that have commands, and what the endings suggest. Both stand side by side in thousands of keys, so they are
/// read in one go.
fn types(root: &'static str, admin: bool, computer: &Computer) -> Vec<Class> {
    let Some(classes) = Key::open(root) else { return Vec::new() };
    let class = |name: String| {
        if name.starts_with('.') {
            let list = classes.child(&format!(r"{name}\OpenWithProgids"))?;
            let key = format!(r"{root}\{name}\OpenWithProgids");
            let suggest = |(kind, _)| Suggestion { key: key.clone(), ending: name.clone(), name: kind, admin };
            return Some(Class::Suggestions(list.values().into_iter().map(suggest).collect()));
        }
        // The places have menus of their own, see `context_menu`.
        if PLACES.iter().any(|place| place.eq_ignore_ascii_case(&name)) {
            return None;
        }
        let verbs = Verbs::of(&classes.child(&format!(r"{name}\shell"))?, computer, admin);
        Some(Class::Kind(Kind { root, admin, key: classes.child(&name)?, name, verbs }))
    };
    share(classes.names(), 8, |names| names.into_iter().filter_map(class).collect())
}

/// Is there nothing in this type but dead commands and a picture that is gone as well? A type of Windows whose command
/// somebody replaced has its own picture, and only loses the command.
fn is_empty(kind: &Kind, probe: &dyn Probe) -> bool {
    let picture = kind.key.child("DefaultIcon").and_then(|icon| icon.text(""));
    !kind.verbs.alive
        && !kind.verbs.dead.is_empty()
        && picture.is_none_or(|picture| missing_path(without_index(&picture), probe).is_some())
        && kind.key.names().iter().all(|n| ["shell", "defaulticon"].contains(&n.to_lowercase().as_str()))
}

/// `lists` are the [`ROOTS`], in tests a branch of their own.
pub fn open_with(computer: &Computer, lists: &[(&'static str, bool)]) -> Vec<Hit> {
    let roots = lists.iter().copied().chain([(EXPLORER, false)]).collect();
    let classes =
        share(roots, 3, |roots| roots.into_iter().flat_map(|(root, admin)| types(root, admin, computer)).collect());
    // A type may stand in both roots.
    let mut kinds: BTreeMap<String, Vec<Kind>> = BTreeMap::new();
    let mut suggestions = Vec::new();
    for class in classes {
        match class {
            Class::Kind(kind) => kinds.entry(kind.name.to_lowercase()).or_default().push(kind),
            Class::Suggestions(some) => suggestions.extend(some),
        }
    }
    kinds.retain(|_, kinds| kinds.iter().any(|kind| !kind.verbs.dead.is_empty()));
    let mut hits = Vec::new();
    // Nothing of these works any more: type, and the missing programs.
    let mut dead = BTreeMap::new();
    for (name, kinds) in kinds {
        if kinds.iter().all(|kind| !kind.verbs.alive && kind.key.child("CurVer").is_none()) {
            // They may go before the suggestion does, but whoever sets up the program again changes them.
            let missing = kinds.iter().flat_map(|kind| kind.verbs.all_missing()).collect::<Missing>();
            let key = |kind: &Kind, verb: &str| format!(r"{}\{}\shell\{verb}", kind.root, kind.name);
            let keys = kinds.iter().flat_map(|kind| kind.verbs.dead.iter().map(move |(verb, _)| key(kind, verb)));
            dead.insert(name, (missing, keys.collect::<Vec<_>>()));
        }
        for kind in kinds {
            let key = format!(r"{}\{}", kind.root, kind.name);
            if is_empty(&kind, &computer.probe(kind.admin)) {
                hits.push(Hit::new(&kind.name, kind.verbs.all_missing(), Change::RegKey { key }, kind.admin));
                continue;
            }
            for (verb, missing) in kind.verbs.dead {
                let change = Change::RegKey { key: format!(r"{key}\shell\{verb}") };
                hits.push(Hit::new(&format!("{} ({verb})", kind.name), missing, change, kind.admin));
            }
        }
    }
    for Suggestion { key, ending, name, admin } in suggestions {
        let Some((missing, keys)) = dead.get(&name.to_lowercase()) else { continue };
        let whose = if key.starts_with(EXPLORER) { " (Explorer)" } else { "" };
        let label = format!("{ending}{whose}: {name}");
        let keys = keys.clone();
        hits.push(Hit { keys, ..Hit::new(&label, missing.clone(), Change::RegValue { key, name }, admin) });
    }
    for &(root, admin) in lists {
        let Some(programs) = Key::open(&format!(r"{root}\Applications")) else { continue };
        for name in programs.names() {
            let Some(shell) = programs.child(&format!(r"{name}\shell")) else { continue };
            let verbs = Verbs::of(&shell, computer, admin);
            if !verbs.alive && !verbs.dead.is_empty() {
                let key = format!(r"{root}\Applications\{name}");
                hits.push(Hit::new(&name, verbs.all_missing(), Change::RegKey { key }, admin));
            }
        }
    }
    hits
}

/// Where classes stand: for 64-bit and for 32-bit programs.
fn class_lists() -> impl Iterator<Item = (String, bool)> {
    let lists = ["CLSID", r"WOW6432Node\CLSID"];
    ROOTS.iter().flat_map(move |&(root, admin)| lists.map(|list| (format!(r"{root}\{list}"), admin)))
}

pub fn com(computer: &Computer) -> Vec<Hit> {
    let lists: Vec<_> = class_lists().filter_map(|(key, admin)| Some((Key::open(&key)?, key, admin))).collect();
    let check = |(classes, key, admin): &(Key, String, bool), name: String| {
        let missing = dead_class(classes, &name, &computer.probe(*admin))?;
        let title = classes.child(&name)?.text("").unwrap_or_else(|| name.clone());
        let hit = Hit::new(&title, missing, Change::RegKey { key: format!(r"{key}\{name}") }, *admin);
        Some((name.to_uppercase(), hit))
    };
    thread::scope(|scope| {
        // Those go with the entry in the menu.
        let in_menus = scope.spawn(|| handlers().map(|(_, class)| class.to_uppercase()).collect::<HashSet<_>>());
        // There are thousands of classes, and nearly all the time goes into opening keys.
        let count = lists.len();
        let dead = share(lists, count, |lists| {
            let one_list = |list: &(Key, String, bool)| {
                let names = list.0.names().into_iter().filter(|name| is_class(name)).collect();
                share(names, 6, |names| names.into_iter().filter_map(|name| check(list, name)).collect())
            };
            lists.iter().flat_map(one_list).collect()
        });
        // Without that list nobody knows which ones to leave out.
        let Ok(in_menus) = in_menus.join() else { return Vec::new() };
        dead.into_iter().filter(|(class, _)| !in_menus.contains(class)).map(|(_, hit)| hit).collect()
    })
}

fn is_class(name: &str) -> bool {
    name.len() == 38 && name.starts_with('{') && name.ends_with('}')
}

/// The missing files of a foreign class, when it has files and not one of them is there. What may not be read counts as
/// there.
fn dead_class(classes: &Key, class: &str, probe: &dyn Probe) -> Option<Missing> {
    let server = |kind: &str| classes.try_child(&format!(r"{class}\{kind}")).ok();
    // Asked first for what nearly all classes have: a library that is there. Most end here.
    let library = match server("InprocServer32")? {
        // .NET names its own library here and the real one in another value.
        Some(key) => Some(missing_file(&key.text("")?, probe).filter(|_| key.value("CodeBase").is_none())?),
        None => None,
    };
    let program = match server("LocalServer32")? {
        Some(key) => {
            let mut missing = missing_program(&key.text("")?, probe)?;
            if let Some(other) = key.text("ServerExecutable") {
                missing.extend(missing_path(&other, probe)?);
            }
            Some(missing)
        }
        None => None,
    };
    let missing: Missing = library.into_iter().chain(program).flatten().collect();
    if missing.is_empty() || !missing.iter().all(|path| is_foreign(path)) {
        return None;
    }
    // Another class may do its work, or a service. Then its own file does not matter.
    let class = classes.child(class)?;
    let elsewhere = class.child("TreatAs").is_some() || class.text("AppID").is_some_and(|app| in_service(&app));
    (!elsewhere).then_some(missing)
}

/// The missing library of a menu entry. The same class may be registered in several places, one that works is enough.
fn dead_handler(computer: &Computer, class: &str) -> Option<Missing> {
    let mut dead = Vec::new();
    for (key, admin) in class_lists() {
        let Some(classes) = Key::open(&key) else { continue };
        if classes.try_child(class).ok()?.is_some() {
            dead.extend(dead_class(&classes, class, &computer.probe(admin))?);
        }
    }
    (!dead.is_empty()).then_some(dead)
}

/// Surely not registered, neither here nor by an app from the store.
fn is_nowhere(class: &str) -> bool {
    let mut lists = class_lists().map(|(key, _)| key).chain([r"HKLM\SOFTWARE\Classes\PackagedCom\ClassIndex".into()]);
    is_class(class)
        && lists.all(|key| {
            Key::open(&key).is_none_or(|classes| classes.try_child(class).is_ok_and(|class| class.is_none()))
        })
}

fn in_service(app: &str) -> bool {
    ROOTS.iter().any(|(root, _)| {
        Key::open(&format!(r"{root}\AppID\{app}")).is_some_and(|key| key.text("LocalService").is_some())
    })
}

/// Surely not from Microsoft. Office, Edge and Visual Studio have classes in common that their updates put right.
fn is_foreign(path: &str) -> bool {
    !path.to_lowercase().split('\\').any(|part| part.starts_with("microsoft"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;
    use crate::finding::{Area, Finding, Plan, RegData, Risk};
    use crate::journal::Journal;
    use crate::progress::Progress;
    use crate::sweep;
    use crate::text::Text;

    /// Such a type keeps its picture and only loses its commands. Then the suggestion must not count as changed: no later
    /// search would find it any more.
    #[test]
    fn a_suggestion_goes_together_with_the_commands_of_its_type() {
        let root = format!(r"HKCU\Software\The Cleaner Test\type {}\Classes", crate::journal::new_run());
        let set = |key: &str, name: &str, text: &str| {
            let data = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            registry::set_value(&format!(r"{root}\{key}"), name, &RegData { kind: 1, data }).unwrap();
        };
        let gone = r#""C:\Cleaner Test Gone\app.exe" "%1""#;
        set(r"Old.type\shell\open\command", "", gone);
        // Its class went already, with the finding about classes.
        set(r"Old.type\shell\open\DropTarget", "Clsid", "{C1EA7E57-0000-4000-8000-0000000000FF}");
        set(r"Old.type\DefaultIcon", "", r"C:\Windows\System32\imageres.dll,1");
        set(r".old\OpenWithProgids", "Old.type", "");
        let cx = Context::new();
        let find = || {
            let hits = open_with(&Computer::of(&cx), &[(String::leak(root.clone()), false)]);
            hits.into_iter().map(|hit| hit.checked().expect("allowed").change).collect::<Vec<_>>()
        };
        let mut changes = find();
        assert_eq!(changes.len(), 2, "{changes:?}");
        // Set up again before anything went
        set(r"Old.type\shell\open\command", "", r#""C:\Cleaner Test Gone\new.exe" "%1""#);
        assert!(changes.iter().all(|change| sweep::possible(change).is_err()));
        set(r"Old.type\shell\open\command", "", gone);
        // The commands first, as when they belong to the computer and the suggestion to the user
        changes.sort_by_key(|change| matches!(change.plain(), Change::RegValue { .. }));
        let dir = tempfile::tempdir().unwrap();
        let text = || Text::same("x");
        let plan = Plan::Changes(changes);
        let finding = Finding::new("orphan:x", Area::Orphans, Risk::Touchy, text(), text(), text(), plan);
        let report = sweep::sweep(&[finding], &Journal::at(dir.path().join("h"), false), &Progress::new());
        assert!(report.open.is_empty(), "{:?}", report.open);
        assert!(registry::value(&format!(r"{root}\.old\OpenWithProgids"), "Old.type").unwrap().is_none());
        assert!(find().is_empty());
        let branch = root.strip_suffix(r"\Classes").unwrap();
        registry::delete_tree(&registry::tree(branch).unwrap().unwrap()).unwrap();
    }

    #[test]
    fn classes_have_a_number_and_foreign_ones_no_microsoft_in_the_path() {
        assert!(is_class("{00000000-0000-0000-0000-000000000046}"));
        assert!(!is_class("CLSID") && !is_class("{0}"));
        assert!(is_foreign(r"C:\Program Files\Old App\shell.dll"));
        assert!(!is_foreign(r"C:\Program Files (x86)\Microsoft\Edge\x.dll"));
        assert!(!is_foreign(r"C:\Program Files\Microsoft Office\root\x.dll"));
    }
}
